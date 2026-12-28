//! Windows primitives: a child `HWND`, WebView2 and a 20 ms `WM_TIMER` pump.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/windows.md

use super::client::{self, EditorClient};
use super::port::{EditorHost, EditorPort, GuiFidelity, NativeWindow};
use hifishifter_plugin_core::sync::MutexExt;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoTaskMemPWSTR,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
};
use windows::core::{w, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateSolidBrush, MonitorFromWindow, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GET_MODULE_HANDLE_EX_FLAG_PIN;
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, GetDpiForMonitor, GetDpiForWindow, GetWindowDpiAwarenessContext,
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Virtual origin of the embedded WebView (`.invalid` never resolves; keep it that way).
const ORIGIN: &str = "https://hifishifter.invalid/";
static WINDOWS: AtomicUsize = AtomicUsize::new(0);
static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static CLASS_LOCK: Mutex<bool> = Mutex::new(false);
static WEBVIEW_MODULE_PIN: OnceLock<Result<(), String>> = OnceLock::new();

/// Editor background while loading (RGB 30/30/34), shared by the window class and WebView2.
const EDITOR_BACKGROUND: COLORREF = COLORREF(0x0022_1E1E); // B=0x22, G=0x1E, R=0x1E
const EDITOR_BACKGROUND_RGB: (u8, u8, u8) = (30, 30, 34);

/// A parked editor window kept after the host closes the panel so the next `attached` reuses it.
struct ParkedWindow {
    /// Stored as a number (not `Send`); Win32 calls run on `thread`.
    hwnd: usize,
    thread: u32,
    token: usize,
    link: Arc<crate::editor::routing::EditorLink>,
    /// Whether the creation-time parent was DPI-unaware (a child's context is fixed at creation).
    unaware_parent: bool,
}
static PARKED: Mutex<Vec<ParkedWindow>> = Mutex::new(Vec::new());
/// Maximum parked windows (guards against odd hosts).
const MAX_PARKED_WINDOWS: usize = 4;

// One pooled WebView2 environment per process; `thread_local` because it is not `Send`.
thread_local! {
    static ENVIRONMENT: RefCell<Option<ICoreWebView2Environment>> = const { RefCell::new(None) };
    static PAGE_REBUILDS: Cell<u32> = const { Cell::new(0) };
}

const MAX_PAGE_REBUILDS: u32 = 3;

/// Extra Chromium switches: precise `performance.memory` and a per-profile disk cache cap
/// (64 MiB).
const BROWSER_ARGUMENTS: &str = "--enable-precise-memory-info --disk-cache-size=67108864";

/// Scope guard switching this thread to the coordinate semantics of the host parent (unaware or
/// PMv2); restored on drop, `HIFISHIFTER_NO_DPI_AWARE=1` disables it (design notes).
struct HostContextScope {
    previous: DPI_AWARENESS_CONTEXT,
}

impl HostContextScope {
    fn enter(reference: HWND) -> Option<Self> {
        if std::env::var_os("HIFISHIFTER_NO_DPI_AWARE").is_some_and(|value| value == "1") {
            return None;
        }
        // SAFETY: read-only query; safe for any HWND.
        let unaware = unsafe {
            AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(reference),
                DPI_AWARENESS_CONTEXT_UNAWARE,
            )
        }
        .as_bool();
        let target = if unaware {
            DPI_AWARENESS_CONTEXT_UNAWARE
        } else {
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
        };
        // SAFETY: the argument is a constant pseudo-handle; failure returns a null one, treated
        // as "not switched".
        let previous = unsafe { SetThreadDpiAwarenessContext(target) };
        if previous.0.is_null() {
            return None;
        }
        Some(Self { previous })
    }
    fn thread_is_pm_v2() -> bool {
        // SAFETY: switch to get the old value and restore at once; constants, no side effects.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        unsafe { SetThreadDpiAwarenessContext(previous) };
        unsafe {
            AreDpiAwarenessContextsEqual(previous, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        }
        .as_bool()
    }
}

impl Drop for HostContextScope {
    fn drop(&mut self) {
        // SAFETY: `previous` is the paired return value of enter(); there is no recovery if
        // restoring fails.
        unsafe { SetThreadDpiAwarenessContext(self.previous) };
    }
}

impl HostContextScope {
    fn force_pm_v2() -> Option<Self> {
        if std::env::var_os("HIFISHIFTER_NO_DPI_AWARE").is_some_and(|value| value == "1") {
            return None;
        }
        // SAFETY: the argument is a constant pseudo-handle; failure returns a null one, treated
        // as "not switched".
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.0.is_null() {
            return None;
        }
        Some(Self { previous })
    }
}

fn wrapper_physical_client(parent: HWND) -> Option<RECT> {
    let _scope = HostContextScope::force_pm_v2()?;
    // SAFETY: read-only query; failure means "unavailable".
    let mut client = RECT::default();
    if unsafe { GetClientRect(parent, &mut client) }.is_err()
        || client.right <= 0
        || client.bottom <= 0
    {
        return None;
    }
    let mut origin = POINT::default();
    if unsafe { ClientToScreen(parent, &mut origin) }.as_bool() {
        Some(RECT {
            left: origin.x,
            top: origin.y,
            right: origin.x + client.right,
            bottom: origin.y + client.bottom,
        })
    } else {
        None
    }
}

/// Whether the DPI popup form is requested (`HIFISHIFTER_DPI_POPUP=1`); off by default.
fn dpi_popup_requested() -> bool {
    std::env::var_os("HIFISHIFTER_DPI_POPUP").is_some_and(|value| value == "1")
}

/// Popup criterion (unaware wrapper, scale above 1); returns the scale for logging.
fn popup_scale_for(parent: HWND) -> Option<f64> {
    if !window_is_unaware(parent) {
        return None;
    }
    monitor_scale_for(parent).filter(|scale| *scale > 1.0)
}

/// Effective scale (`DPI / 96`) of the window's monitor (queried under PMv2).
fn monitor_scale_for(window: HWND) -> Option<f64> {
    let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_invalid() {
        return None;
    }
    let _scope = HostContextScope::force_pm_v2()?;
    let mut dpi_x = 0_u32;
    let mut dpi_y = 0_u32;
    // SAFETY: read-only query; failure means "scale unavailable".
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err() {
        return None;
    }
    (dpi_y > 0).then(|| f64::from(dpi_y) / 96.0)
}

/// Parent of the reference window (the host wrapper); itself for non-embedded forms.
fn context_reference(hwnd: HWND) -> HWND {
    // SAFETY: a failed query returns null and the caller uses the window itself. `GA_PARENT`, not
    // `GA_ROOT`: the reference is the layer that directly wraps the child.
    let parent = unsafe { GetAncestor(hwnd, GA_PARENT) };
    if parent.0.is_null() || parent == hwnd {
        hwnd
    } else {
        parent
    }
}

/// One-time DPI facts at the attach point, logged on one line (see the design notes).
fn log_host_dpi_facts(parent: HWND) {
    let thread = unsafe { GetCurrentThreadId() };
    let (dpi, pm_v2, unaware, thread_pm_v2) = {
        // SAFETY: read-only query; `AreDpiAwarenessContextsEqual` is safe for any pseudo-handle.
        let context = unsafe { GetWindowDpiAwarenessContext(parent) };
        let (dpi, pm_v2, unaware) = unsafe {
            (
                GetDpiForWindow(parent),
                AreDpiAwarenessContextsEqual(context, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                    .as_bool(),
                AreDpiAwarenessContextsEqual(context, DPI_AWARENESS_CONTEXT_UNAWARE).as_bool(),
            )
        };
        (dpi, pm_v2, unaware, HostContextScope::thread_is_pm_v2())
    };
    crate::gui_log_line(&format!(
        "editor DPI facts: parent-dpi={dpi} parent-pmv2={pm_v2} parent-unaware={unaware} \
         thread-pmv2={thread_pm_v2} thread=0x{thread:x} loader-promote={}",
        crate::host_identity::wrapper_thread_dpi_promote_outcome()
    ));
}

fn cached_environment() -> Option<ICoreWebView2Environment> {
    ENVIRONMENT.with(|slot| slot.borrow().clone())
}

fn store_environment(environment: &ICoreWebView2Environment) {
    ENVIRONMENT.with(|slot| *slot.borrow_mut() = Some(environment.clone()));
}

fn drop_environment() {
    ENVIRONMENT.with(|slot| *slot.borrow_mut() = None);
}

fn environment_options() -> ICoreWebView2EnvironmentOptions {
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: only writes the object's own `UnsafeCell<String>`; no aliased borrow.
    unsafe { options.set_additional_browser_arguments(BROWSER_ARGUMENTS.to_string()) };
    options.into()
}

/// WebView2 user data directory: one per process under the local data directory.
fn profile_directory() -> Result<Vec<u16>, String> {
    let profile = hifishifter_kernel::config_location::local_data_subdir("webview")
        .join(format!("view-{}", std::process::id()));
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    Ok(wide(&profile.to_string_lossy()))
}

fn window_is_unaware(window: HWND) -> bool {
    // SAFETY: read-only query; pseudo-handle comparison is safe for any HWND.
    unsafe {
        AreDpiAwarenessContextsEqual(
            GetWindowDpiAwarenessContext(window),
            DPI_AWARENESS_CONTEXT_UNAWARE,
        )
    }
    .as_bool()
}

/// Takes a reusable parked window (same thread, link, form and parent DPI context) and destroys
/// dead entries on the way.
fn take_parked_window(
    link: &Arc<crate::editor::routing::EditorLink>,
    parent: HWND,
) -> Option<ParkedWindow> {
    let thread = unsafe { GetCurrentThreadId() };
    let adopt_unaware = window_is_unaware(parent);
    let popup_wanted = dpi_popup_requested() && popup_scale_for(parent).is_some();
    let mut dead = Vec::new();
    let taken = {
        let mut parked = PARKED.lock_or_recover();
        let mut index = 0;
        let mut found = None;
        while index < parked.len() {
            let entry = &parked[index];
            let key = WindowKey {
                hwnd: entry.hwnd,
                thread: entry.thread,
                token: entry.token,
            };
            let alive = entry.thread == thread
                && key.valid()
                && key.client().is_some_and(|client| {
                    let client = client.borrow();
                    // A vanished link owner means the FX instance is gone: the window is useless.
                    !client.is_dead() && client.link.owner().is_ok()
                });
            if !alive {
                dead.push(parked.remove(index));
                continue;
            }
            if found.is_none()
                && !popup_wanted
                && entry.unaware_parent == adopt_unaware
                && Arc::ptr_eq(&entry.link, link)
            {
                found = Some(parked.remove(index));
                continue;
            }
            index += 1;
        }
        found
    };
    for entry in dead {
        destroy_parked(entry);
    }
    taken
}

fn destroy_parked(entry: ParkedWindow) {
    let hwnd = HWND(entry.hwnd as *mut c_void);
    if unsafe { GetCurrentThreadId() } == entry.thread {
        let _ = unsafe { DestroyWindow(hwnd) };
    } else {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

/// Hides the window under a message-only window; `true` on success (caller must not destroy).
fn park_window(hwnd: HWND, thread: u32, token: usize) -> bool {
    let key = WindowKey {
        hwnd: hwnd.0 as usize,
        thread,
        token,
    };
    let Some(client) = key.client() else {
        return false;
    };
    {
        let client = client.borrow();
        // Page dead or FX instance being destroyed: not reusable.
        if client.is_dead() || client.link.owner().is_err() {
            return false;
        }
    }
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowData;
    if pointer.is_null() {
        return false;
    }
    if unsafe { !(*pointer).popup_anchor.get().0.is_null() } {
        return false;
    }
    let Ok(parent) = (unsafe { GetParent(hwnd) }) else {
        return false;
    };
    let unaware_parent = window_is_unaware(parent);
    let link = client.borrow().link.clone();
    let port = unsafe { (*pointer).port.clone() };
    // Stop rendering, hide, then re-parent: the host destroying its parent must not find us.
    port.set_page_visible(false);
    let _ = unsafe { KillTimer(Some(hwnd), 0x4853) };
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        if SetParent(hwnd, Some(HWND_MESSAGE)).is_err() {
            // Re-parenting failed: let Drop destroy the window.
            let _ = SetParent(hwnd, Some(parent));
            return false;
        }
    }
    let entry = ParkedWindow {
        hwnd: hwnd.0 as usize,
        thread,
        token,
        link,
        unaware_parent,
    };
    let evicted = {
        let mut parked = PARKED.lock_or_recover();
        let evicted = if parked.len() >= MAX_PARKED_WINDOWS {
            Some(parked.remove(0))
        } else {
            None
        };
        parked.push(entry);
        evicted
    };
    if let Some(evicted) = evicted {
        destroy_parked(evicted);
    }
    true
}

fn adopt_parked(
    parked: ParkedWindow,
    parent: HWND,
    width: i32,
    height: i32,
) -> Result<WindowsHost, String> {
    let hwnd = HWND(parked.hwnd as *mut c_void);
    let attached = (|| -> Result<(), String> {
        let _dpi_scope = HostContextScope::enter(parent);
        // Fill the host parent's client area (same ruler as `attach`).
        let mut parent_client = RECT::default();
        let (width, height) = if unsafe { GetClientRect(parent, &mut parent_client) }.is_ok()
            && parent_client.right > 0
            && parent_client.bottom > 0
        {
            (parent_client.right, parent_client.bottom)
        } else {
            (width, height)
        };
        unsafe { SetParent(hwnd, Some(parent)) }.map_err(|e| e.to_string())?;
        unsafe { MoveWindow(hwnd, 0, 0, width, height, true) }.map_err(|e| e.to_string())?;
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNA) };
        Ok(())
    })();
    if let Err(error) = attached {
        // Already out of the pool: destroy it.
        destroy_parked(parked);
        return Err(error);
    }
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowData;
    if pointer.is_null() {
        destroy_parked(parked);
        return Err("parked window lost its data".into());
    }
    // Make the page visible again and fit the new parent.
    let port = unsafe { (*pointer).port.clone() };
    port.set_page_visible(true);
    port.sync_bounds(hwnd);
    port.clear_error();
    if unsafe { SetTimer(Some(hwnd), 0x4853, 20, None) } == 0 {
        port.show_error("UI response timer unavailable");
    }
    crate::gui_log_line(&format!(
        "editor view resumed (parked window 0x{:x} reused)",
        parked.hwnd
    ));
    Ok(WindowsHost {
        key: WindowKey {
            hwnd: parked.hwnd,
            thread: parked.thread,
            token: parked.token,
        },
    })
}

/// Destroys all parked windows before `ExitDll` (they would keep `WINDOWS` non-zero).
fn destroy_parked_windows() {
    let entries: Vec<ParkedWindow> = {
        let mut parked = PARKED.lock_or_recover();
        std::mem::take(&mut *parked)
    };
    for entry in entries {
        destroy_parked(entry);
    }
}

/// Window data on `GWLP_USERDATA`: the only way from an HWND back to the policy state.
struct WindowData {
    client: Rc<RefCell<EditorClient>>,
    port: Rc<WindowsPort>,
    capturered: Rc<Cell<bool>>,
    token: usize,
    /// Geometry reference of the popup form: the `attached` parent (not the top-level ancestor).
    popup_anchor: Cell<HWND>,
}
impl Drop for WindowData {
    fn drop(&mut self) {
        // Order: close the policy layer first, then COM (late callbacks must not see a live state).
        self.client.borrow_mut().close();
        self.port.close();
        let _ = unsafe { KillTimer(Some(self.port.hwnd.get()), 0x4853) };
        // The user data directory is shared per process and swept later (`temp_sweep`).
        unsafe {
            CoUninitialize();
        }
    }
}

pub(super) struct WindowsPort {
    hwnd: Cell<HWND>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    /// Last (width, height, scale bits) given to WebView2; skips `SetBounds` when unchanged.
    bounds: Cell<Option<(i32, i32, u64)>>,
    error_window: RefCell<Option<HWND>>,
}
impl EditorPort for WindowsPort {
    fn set_title(&self, title: &str) {
        let hwnd = self.hwnd.get();
        if hwnd.0.is_null() {
            return;
        }
        let text = wide(title);
        let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(text.as_ptr())) };
    }

    fn post_message(&self, text: &str) -> bool {
        let controller = self.controller.borrow().clone();
        let Some(controller) = controller else {
            return false;
        };
        let Ok(browser) = (unsafe { controller.CoreWebView2() }) else {
            return false;
        };
        let text = wide(text);
        unsafe { browser.PostWebMessageAsJson(PCWSTR(text.as_ptr())) }.is_ok()
    }

    fn show_error(&self, text: &str) {
        let hwnd = self.hwnd.get();
        let text = wide(&format!("HiFiShifter editor: {text}"));
        let existing = *self.error_window.borrow();
        if let Some(existing) = existing {
            let _ = unsafe { SetWindowTextW(existing, PCWSTR(text.as_ptr())) };
            return;
        }
        // A real STATIC control, created in the wrapper's DPI context.
        let _dpi_scope = HostContextScope::enter(context_reference(hwnd));
        let created = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE,
                12,
                12,
                600,
                120,
                Some(hwnd),
                None,
                None,
                None,
            )
        };
        drop(_dpi_scope);
        if let Ok(window) = created {
            *self.error_window.borrow_mut() = Some(window);
        }
    }

    fn close(&self) {
        // Close calls back synchronously: hold no `RefCell` borrow.
        let controller = self.controller.borrow_mut().take();
        if let Some(controller) = controller {
            let _ = unsafe { controller.Close() };
        }
    }
}

pub(super) struct WindowsHost {
    key: WindowKey,
}
#[derive(Clone, Copy)]
pub(super) struct WindowKey {
    hwnd: usize,
    thread: u32,
    token: usize,
}
impl WindowKey {
    fn valid(self) -> bool {
        let hwnd = HWND(self.hwnd as *mut c_void);
        unsafe {
            IsWindow(Some(hwnd)).as_bool()
                && GetPropW(hwnd, w!("HiFiShifter.ARA.ViewToken")).0 as usize == self.token
        }
    }
    fn client(self) -> Option<Rc<RefCell<EditorClient>>> {
        if !self.valid() {
            return None;
        }
        let hwnd = HWND(self.hwnd as *mut c_void);
        let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowData;
        if pointer.is_null() {
            return None;
        }
        Some(unsafe { (*pointer).client.clone() })
    }
    fn focus(self) -> Result<(), String> {
        if unsafe { GetCurrentThreadId() } != self.thread || !self.valid() {
            return Err("focus on stale window or off UI thread".into());
        }
        let hwnd = HWND(self.hwnd as *mut c_void);
        let current = unsafe { GetFocus() };
        if current == hwnd || unsafe { IsChild(hwnd, current) }.as_bool() {
            return Ok(());
        }
        let result = unsafe { SetFocus(Some(hwnd)) };
        // A first `SetFocus` can return Err although focus was set.
        let focused = unsafe { GetFocus() };
        if focused == hwnd || unsafe { IsChild(hwnd, focused) }.as_bool() {
            Ok(())
        } else {
            result.map(|_| ()).map_err(|e| e.to_string())
        }
    }
    fn popup_anchor(self) -> Option<HWND> {
        if !self.valid() {
            return None;
        }
        let hwnd = HWND(self.hwnd as *mut c_void);
        let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowData;
        if pointer.is_null() {
            return None;
        }
        // SAFETY: valid while the window lives (checked by valid()).
        let anchor = unsafe { (*pointer).popup_anchor.get() };
        (!anchor.0.is_null()).then_some(anchor)
    }
    fn resize(self, width: i32, height: i32) -> Result<(), String> {
        if unsafe { GetCurrentThreadId() } != self.thread || !self.valid() {
            return Err("resize on stale window or off UI thread".into());
        }
        let hwnd = HWND(self.hwnd as *mut c_void);
        // Popup: size is the physical client area of the host's rectangle.
        if let Some(anchor) = self.popup_anchor() {
            sync_popup_to_anchor(hwnd, anchor);
            return Ok(());
        }
        // Fit to the parent client area, not the host's (width, height) (see the design notes).
        fit_child_to_parent(hwnd, Some((width, height))).map(|_| ())
    }
}
impl EditorHost for WindowsHost {
    fn fidelity(&self) -> GuiFidelity {
        GuiFidelity::Embedded
    }

    fn resize(&self, width: i32, height: i32) -> Result<(), String> {
        self.key.resize(width, height)
    }

    fn focus(&self) -> Result<(), String> {
        self.key.focus()
    }

    fn forward_edit_key(&self, key: char, mods: i16, down: bool) -> bool {
        if unsafe { GetCurrentThreadId() } != self.key.thread {
            return false;
        }
        let Some(client) = self.key.client() else {
            return false;
        };
        let handled = client.borrow_mut().forward_edit_key(key, mods, down);
        handled
    }

    fn host_tick(&self) {}

    fn close(&self) {
        // `Drop` does the teardown.
    }
}
impl Drop for WindowsHost {
    fn drop(&mut self) {
        let hwnd = HWND(self.key.hwnd as *mut c_void);
        if !self.key.valid() {
            return;
        }
        if unsafe { GetCurrentThreadId() } != self.key.thread {
            // COM is closed by the window's own thread.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            return;
        }
        // Try parking first; popup, dead page or failed re-parent still destroys.
        if park_window(hwnd, self.key.thread, self.key.token) {
            return;
        }
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

fn module() -> Result<HMODULE, String> {
    let mut module = HMODULE::default();
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(module_address as *const () as *const u16),
            &mut module,
        )
    }
    .map_err(|e| e.to_string())?;
    Ok(module)
}
fn module_address() {}
/// Pins this module until the host exits: environment creation has no cancel API and late COM
/// callbacks still enter this DLL.
fn pin_callback_code() -> Result<(), String> {
    WEBVIEW_MODULE_PIN
        .get_or_init(|| {
            let mut handle = HMODULE::default();
            unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                    PCWSTR(module_address as *const () as *const u16),
                    &mut handle,
                )
            }
            .map_err(|e| e.to_string())
        })
        .clone()
}
fn assets() -> Result<PathBuf, String> {
    crate::editor::resources::frontend_directory()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn register_class() -> Result<(), String> {
    let mut registered = CLASS_LOCK.lock_or_recover();
    if *registered {
        return Ok(());
    }
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: HINSTANCE(module()?.0),
        lpszClassName: w!("HiFiShifter.ARA.Editor"),
        hbrBackground: unsafe { CreateSolidBrush(EDITOR_BACKGROUND) },
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        // windows 0.62 renamed `Error::from_win32` to `from_thread` (same semantics:
        // this thread's GetLastError).
        return Err(windows::core::Error::from_thread().to_string());
    }
    *registered = true;
    Ok(())
}
pub(super) fn shutdown() -> bool {
    destroy_parked_windows();
    if WINDOWS.load(Ordering::Acquire) != 0 {
        crate::gui_log_line("ExitDll refused: native editor windows still alive");
        return false;
    }
    let mut registered = CLASS_LOCK.lock_or_recover();
    if *registered {
        let Ok(module) = module() else {
            return false;
        };
        if unsafe { UnregisterClassW(w!("HiFiShifter.ARA.Editor"), Some(HINSTANCE(module.0))) }
            .is_err()
        {
            return false;
        }
        *registered = false;
    }
    true
}

impl WindowsHost {
    /// Creates the child window on the host UI thread; no nested message pump.
    pub(super) fn attach(
        parent: NativeWindow,
        width: i32,
        height: i32,
        link: Arc<crate::editor::routing::EditorLink>,
    ) -> Result<Self, String> {
        if let Ok(owner) = link.owner() {
            owner.startup_stage(crate::startup::Stage::Attached);
        }
        let parent = HWND(parent as *mut c_void);
        if !unsafe { IsWindow(Some(parent)) }.as_bool() {
            return Err("parent is not a live HWND".into());
        }
        let thread = unsafe { GetCurrentThreadId() };
        if unsafe { GetWindowThreadProcessId(parent, None) } != thread {
            return Err("IPlugView attached off the parent UI thread".into());
        }
        register_class()?;
        log_host_dpi_facts(parent);
        // Reuse first, before `CoInitializeEx` and the new client.
        if let Some(parked) = take_parked_window(&link, parent) {
            match adopt_parked(parked, parent, width, height) {
                Ok(host) => return Ok(host),
                Err(error) => crate::gui_log_line(&format!(
                    "parked editor window unusable ({error}); creating a fresh one"
                )),
            }
        }
        let instance = HINSTANCE(module()?.0);
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        initialized
            .ok()
            .map_err(|e| format!("WebView2 STA unavailable: {e}"))?;
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed) as usize;
        // Create the client first: the window data holds it (WM_NCCREATE reads it).
        let client = EditorClient::open(link);
        let port = Rc::new(WindowsPort {
            hwnd: Cell::new(HWND::default()),
            controller: RefCell::new(None),
            bounds: Cell::new(None),
            error_window: RefCell::new(None),
        });
        let capturered = Rc::new(Cell::new(false));
        let data = Box::into_raw(Box::new(WindowData {
            client: client.clone(),
            port: port.clone(),
            capturered: capturered.clone(),
            token,
            popup_anchor: Cell::new(HWND::default()),
        }));
        // Default form: an ordinary child window (popup only via `HIFISHIFTER_DPI_POPUP=1`).
        if dpi_popup_requested() {
            if let Some(scale) = popup_scale_for(parent) {
                return Self::attach_popup(
                    parent, data, port, client, capturered, scale, token, thread, instance, width,
                    height,
                );
            }
        }
        // The child's awareness context is fixed at creation, so match the wrapper here.
        let _dpi_scope = HostContextScope::enter(parent);
        // Initial size from the parent client area, not the negotiated `getSize` numbers.
        let mut parent_client = RECT::default();
        let (create_width, create_height) = if unsafe { GetClientRect(parent, &mut parent_client) }
            .is_ok()
            && parent_client.right > 0
            && parent_client.bottom > 0
        {
            (parent_client.right, parent_client.bottom)
        } else {
            (width, height)
        };
        let result = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("HiFiShifter.ARA.Editor"),
                w!("HiFiShifter ARA"),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0,
                0,
                create_width,
                create_height,
                Some(parent),
                None,
                Some(instance),
                Some(data.cast()),
            )
        };
        drop(_dpi_scope);
        // Log the geometry facts that decide the content surface (see `content_geometry`).
        crate::gui_log_line(&format!(
            "editor embed: parent-client={create_width}x{create_height} \
             parent-unaware={} display-scale={:.2}",
            window_is_unaware(parent),
            monitor_scale_for(parent).unwrap_or(1.0)
        ));
        let hwnd = match result {
            Ok(hwnd) => hwnd,
            Err(error) => {
                // Before WM_NCCREATE `data` is unowned; afterwards WM_NCDESTROY frees it.
                if !capturered.get() {
                    unsafe {
                        drop(Box::from_raw(data));
                    }
                }
                return Err(format!("create child window: {error}"));
            }
        };
        port.hwnd.set(hwnd);
        client.borrow_mut().set_window(hwnd.0 as usize);
        let host = Self {
            key: WindowKey {
                hwnd: hwnd.0 as usize,
                thread,
                token,
            },
        };
        if unsafe { SetTimer(Some(hwnd), 0x4853, 20, None) } == 0 {
            port.show_error("UI response timer unavailable");
        }
        if let Err(error) = begin_browser(&client, &port) {
            port.show_error(&error);
            // Half-failed attach: stop the 20 ms timer.
            unsafe {
                let _ = KillTimer(Some(hwnd), 0x4853);
            }
        }
        Ok(host)
    }

    /// Popup-form attach (opt-in, see `dpi_popup_requested`): a top-level window synced every
    /// tick to the host's rectangle; owner and geometry anchor differ (design notes).
    #[allow(clippy::too_many_arguments)]
    fn attach_popup(
        parent: HWND,
        data: *mut WindowData,
        port: Rc<WindowsPort>,
        client: Rc<RefCell<EditorClient>>,
        capturered: Rc<Cell<bool>>,
        scale: f64,
        token: usize,
        thread: u32,
        instance: HINSTANCE,
        width: i32,
        height: i32,
    ) -> Result<Self, String> {
        let root = unsafe { GetAncestor(parent, GA_ROOT) };
        let owner = if root.0.is_null() || root == parent {
            parent
        } else {
            root
        };
        let anchor = parent;
        let physical = wrapper_physical_client(anchor);
        let (x, y, width, height) = physical
            .map(|rect| {
                (
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                )
            })
            .unwrap_or_else(|| {
                // Scale the negotiated values; the next tick's sync corrects any error.
                let scaled = ((width as f64) * scale).round().max(1.0) as i32;
                let scaled_height = ((height as f64) * scale).round().max(1.0) as i32;
                let mut origin = POINT::default();
                {
                    let _scope = HostContextScope::force_pm_v2();
                    let _ = unsafe { ClientToScreen(anchor, &mut origin) };
                }
                (origin.x, origin.y, scaled, scaled_height)
            });
        crate::gui_log_line(&format!(
            "editor popup: anchor=0x{:x} owner=0x{:x} scale={scale:.2} rect=({x},{y},{width},{height})",
            anchor.0 as usize, owner.0 as usize
        ));
        // Force PMv2: a popup must not follow the wrapper's context.
        let _dpi_scope = HostContextScope::force_pm_v2();
        let result = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0),
                w!("HiFiShifter.ARA.Editor"),
                w!("HiFiShifter ARA"),
                WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
                x,
                y,
                width,
                height,
                Some(owner),
                None,
                Some(instance),
                Some(data.cast()),
            )
        };
        drop(_dpi_scope);
        let hwnd = match result {
            Ok(hwnd) => hwnd,
            Err(error) => {
                // Before WM_NCCREATE `data` is unowned; afterwards WM_NCDESTROY frees it.
                if !capturered.get() {
                    unsafe {
                        drop(Box::from_raw(data));
                    }
                }
                return Err(format!("create editor popup: {error}"));
            }
        };
        // SAFETY: `data` is ours; the window has not taken ownership yet.
        unsafe { (*data).popup_anchor.set(anchor) };
        port.hwnd.set(hwnd);
        client.borrow_mut().set_window(hwnd.0 as usize);
        let host = Self {
            key: WindowKey {
                hwnd: hwnd.0 as usize,
                thread,
                token,
            },
        };
        if unsafe { SetTimer(Some(hwnd), 0x4853, 20, None) } == 0 {
            port.show_error("UI response timer unavailable");
        }
        if let Err(error) = begin_browser(&client, &port) {
            port.show_error(&error);
            unsafe {
                let _ = KillTimer(Some(hwnd), 0x4853);
            }
        }
        Ok(host)
    }
}

/// Fits the embedded child to the host parent client area; `Ok(true)` = it was moved. `fallback`
/// is used when the parent cannot be measured (see the design notes).
fn fit_child_to_parent(hwnd: HWND, fallback: Option<(i32, i32)>) -> Result<bool, String> {
    let parent = match unsafe { GetParent(hwnd) } {
        Ok(parent) if !parent.0.is_null() => parent,
        _ => {
            return match fallback {
                Some((width, height)) => unsafe { MoveWindow(hwnd, 0, 0, width, height, true) }
                    .map(|_| true)
                    .map_err(|error| error.to_string()),
                None => Ok(false),
            };
        }
    };
    // Switch again so measuring and `MoveWindow` use the parent's coordinate semantics.
    let _dpi_scope = HostContextScope::enter(parent);
    let mut client = RECT::default();
    let (width, height) = if unsafe { GetClientRect(parent, &mut client) }.is_ok()
        && client.right > 0
        && client.bottom > 0
    {
        (client.right, client.bottom)
    } else if let Some(size) = fallback {
        size
    } else {
        return Ok(false);
    };
    let mut current = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut current) }.is_ok()
        && current.right == width
        && current.bottom == height
    {
        return Ok(false);
    }
    unsafe { MoveWindow(hwnd, 0, 0, width, height, true) }
        .map(|_| true)
        .map_err(|error| error.to_string())
}

/// The WebView content surface from one window measurement.
struct EditorGeometry {
    client: (i32, i32),
    /// Raw pixel surface for `SetBounds`.
    content: (i32, i32),
    scale: f64,
    unaware: bool,
}

/// Decides the content surface: unaware window = window coordinates, scale 1; aware window =
/// physical client area, monitor scale (see the design notes).
fn content_geometry(
    client: (i32, i32),
    physical: (i32, i32),
    unaware: bool,
    monitor_scale: f64,
) -> EditorGeometry {
    if unaware {
        return EditorGeometry {
            client,
            content: client,
            scale: 1.0,
            unaware,
        };
    }
    EditorGeometry {
        client,
        content: physical,
        scale: if monitor_scale > 0.0 {
            monitor_scale
        } else {
            1.0
        },
        unaware,
    }
}

/// Measures the editor window once; decide the awareness context first (see the design notes).
fn editor_geometry(window: HWND) -> Option<EditorGeometry> {
    let mut client = RECT::default();
    {
        let _scope = HostContextScope::enter(window);
        if unsafe { GetClientRect(window, &mut client) }.is_err() {
            return None;
        }
    }
    if client.right <= 0 || client.bottom <= 0 {
        return None;
    }
    let client = (client.right, client.bottom);
    if window_is_unaware(window) {
        // Unaware: content matches the window; do not read physical values.
        return Some(content_geometry(client, client, true, 1.0));
    }
    // Aware window: measure again from PMv2 (the host may have changed the thread context).
    let mut physical = RECT::default();
    {
        let _scope = HostContextScope::force_pm_v2();
        if unsafe { GetClientRect(window, &mut physical) }.is_err() {
            return None;
        }
    }
    if physical.right <= 0 || physical.bottom <= 0 {
        return None;
    }
    let physical = (physical.right, physical.bottom);
    Some(content_geometry(
        client,
        physical,
        false,
        monitor_scale_for(window).unwrap_or(1.0),
    ))
}

#[cfg(test)]
mod geometry_tests {
    use super::*;

    /// An unaware window's content surface is in window coordinates, or DWM stretches it twice.
    #[test]
    fn an_unaware_window_sizes_the_view_in_window_coordinates() {
        let geometry = content_geometry((1100, 720), (1375, 900), true, 1.25);
        assert_eq!(
            geometry.content,
            (1100, 720),
            "不感知窗口的 raw surface 是窗口坐标，不是屏幕物理值"
        );
        assert_eq!(
            geometry.scale, 1.0,
            "屏幕缩放由 DWM 完成，WebView 再乘一次就是二次放大"
        );
    }

    /// An aware window: physical client area and monitor scale (inputs differ on purpose).
    #[test]
    fn an_aware_window_sizes_the_view_in_physical_pixels() {
        let geometry = content_geometry((880, 576), (1100, 720), false, 1.25);
        assert_eq!(geometry.content, (1100, 720), "感知窗口按物理像素合成");
        assert_eq!(geometry.scale, 1.25, "rasterization scale 跟随显示器");
    }

    #[test]
    fn a_missing_monitor_scale_falls_back_to_one() {
        let geometry = content_geometry((1100, 720), (1100, 720), false, 0.0);
        assert_eq!(geometry.scale, 1.0);
    }
}

/// Puts the popup back onto the host's rectangle every tick (only when changed) and follows
/// visibility; returns whether it was moved.
fn sync_popup_to_anchor(hwnd: HWND, anchor: HWND) -> bool {
    let Some(rect) = wrapper_physical_client(anchor) else {
        return false;
    };
    let shown = unsafe { IsWindowVisible(anchor) }.as_bool();
    let _scope = HostContextScope::force_pm_v2();
    // SAFETY: read-only query; popup and anchor are live windows (checked in the timer callback).
    let mut current = RECT::default();
    let same = unsafe { GetWindowRect(hwnd, &mut current) }.is_ok()
        && current.left == rect.left
        && current.top == rect.top
        && current.right == rect.right
        && current.bottom == rect.bottom;
    if !same {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
            );
        }
    }
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    if shown && !visible {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    } else if !shown && visible {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
    true
}

/// Touches a `RefCell` from re-entrant window messages with `try_borrow_mut`, dropping the update
/// when already borrowed (idempotent hints; see the design notes).
fn try_update<T, R>(cell: &RefCell<T>, update: impl FnOnce(&mut T) -> R) -> Option<R> {
    match cell.try_borrow_mut() {
        Ok(mut value) => Some(update(&mut value)),
        Err(_) => {
            log::debug!("[gui] skipped a re-entrant editor update while the client was borrowed");
            None
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Panics must not cross the Win32 callback stack.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            let data = &*(create.lpCreateParams as *const WindowData);
            data.capturered.set(true);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            WINDOWS.fetch_add(1, Ordering::AcqRel);
            if SetPropW(
                hwnd,
                w!("HiFiShifter.ARA.ViewToken"),
                Some(HANDLE(data.token as *mut c_void)),
            )
            .is_err()
            {
                return LRESULT(0);
            }
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData;
        if !pointer.is_null() {
            if message == WM_TIMER && wparam.0 == 0x4853 {
                // The host may re-enter and close the window: hold the Rc, never touch WindowData
                // after the call.
                let client = (*pointer).client.clone();
                // Take the anchor before `tick` (it may destroy this window; later use is a UAF).
                let anchor = (*pointer).popup_anchor.get();
                client::tick(&client);
                // Geometry follow: the popup gets no resize notice; the embedded size can go stale.
                if !anchor.0.is_null() {
                    sync_popup_to_anchor(hwnd, anchor);
                } else {
                    let _ = fit_child_to_parent(hwnd, None);
                }
                // Rebuild on the same HWND; close only after the rebuild cap.
                if client.borrow().is_dead() {
                    let port = (*pointer).port.clone();
                    if let Err(reason) = rebuild_page(&client, &port) {
                        crate::gui_log_line(&format!("closing the editor view: {reason}"));
                        let _ = DestroyWindow(hwnd);
                    }
                }
                return LRESULT(0);
            } else if message == WM_KILLFOCUS {
                // wParam is the window about to gain focus (see `EditorClient::previous_focus`).
                let client = (*pointer).client.clone();
                try_update(&client, |client| client.note_previous_focus(wparam.0));
            } else if message == WM_SETFOCUS {
                // Let the page restore its own DOM focus (ExecuteScript may call the host; hold no
                // borrow) and clear the "host handles this key" bookkeeping (see the design notes).
                let client = (*pointer).client.clone();
                // Re-entry safe: see `try_update`.
                try_update(&client, |client| client.note_focus_regained());
                let port = (*pointer).port.clone();
                port.focus_page();
                return LRESULT(0);
            } else if message == WM_SIZE {
                let port = (*pointer).port.clone();
                port.sync_bounds(hwnd);
            } else if message == WM_DPICHANGED || message == WM_DPICHANGED_AFTERPARENT {
                // A DPI change re-applies the bounds (child: `_AFTERPARENT`, top-level: plain).
                let port = (*pointer).port.clone();
                port.sync_bounds(hwnd);
            } else if message == WM_CLOSE {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            } else if message == WM_NCDESTROY {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = RemovePropW(hwnd, w!("HiFiShifter.ARA.ViewToken"));
                drop(Box::from_raw(pointer));
                WINDOWS.fetch_sub(1, Ordering::AcqRel);
            }
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }))
    .unwrap_or(LRESULT(0))
}

/// Rewrites `import_native_audio_file` into `import_audio_item` (the disk path lives only on the
/// COM `AdditionalObjects`); `None` = not a drop import, pass through.
fn native_file_request(
    args: &ICoreWebView2WebMessageReceivedEventArgs,
    view_id: &str,
    text: &str,
) -> Option<Result<String, serde_json::Value>> {
    if !text.contains("import_native_audio_file") {
        return None;
    }
    let mut request = serde_json::from_str::<serde_json::Value>(text).ok()?;
    if request["command"] != "import_native_audio_file" {
        return None;
    }
    let path = (|| -> Result<String, String> {
        if request
            .get("args")
            .is_some_and(|value| !value.is_object() && !value.is_null())
        {
            return Err("native File args must be an object".into());
        }
        let extra: ICoreWebView2WebMessageReceivedEventArgs2 =
            args.cast().map_err(|_| "native File bridge unavailable")?;
        let objects = unsafe { extra.AdditionalObjects() }.map_err(|e| e.to_string())?;
        let mut count = 0;
        unsafe { objects.Count(&mut count) }.map_err(|e| e.to_string())?;
        if count != 1 {
            return Err("exactly one native File is required".into());
        }
        let file: ICoreWebView2File = unsafe { objects.GetValueAtIndex(0) }
            .map_err(|e| e.to_string())?
            .cast()
            .map_err(|_| "additional object is not a disk File")?;
        let mut path = PWSTR::null();
        unsafe { file.Path(&mut path) }.map_err(|e| e.to_string())?;
        let path = CoTaskMemPWSTR::from(path).to_string();
        if !std::path::Path::new(&path).is_absolute() {
            return Err("dragged File has no native disk path; use File menu import".into());
        }
        Ok(path)
    })();
    match path {
        Ok(path) => {
            request["command"] = serde_json::json!("import_audio_item");
            request["args"]["audioPath"] = serde_json::json!(path);
            Some(Ok(request.to_string()))
        }
        Err(error) => {
            // Failures use the same receipt channel; only this layer knows the COM parameters.
            let id = request["id"].as_u64().unwrap_or_default();
            Some(Err(
                serde_json::json!({"version":1,"viewId":view_id,"id":id,
                "ok":false,"errorKind":"transient","error":error}),
            ))
        }
    }
}

/// Creates (or reuses) the WebView2 environment, then a controller on this window's HWND.
fn begin_browser(state: &Rc<RefCell<EditorClient>>, port: &Rc<WindowsPort>) -> Result<(), String> {
    let folder = assets()?;
    pin_callback_code()?;
    let started = std::time::Instant::now();
    if let Some(environment) = cached_environment() {
        crate::gui_log_line("webview: environment reused (per-thread pool)");
        return create_controller(&environment, state, port, folder, true);
    }
    crate::gui_log_line("webview: creating the environment");
    let profile = profile_directory()?;
    let weak = Rc::downgrade(state);
    let outer_port = port.clone();
    let completed = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| {
            let Some(state) = weak.upgrade() else {
                return Ok(());
            };
            if state.borrow().closed {
                return Ok(());
            }
            let environment = match (result, environment) {
                (Ok(()), Some(environment)) => environment,
                (Err(error), _) => {
                    crate::gui_log_line(&format!(
                        "webview: environment failed after {}ms: {error}",
                        started.elapsed().as_millis()
                    ));
                    outer_port.show_error(&error.to_string());
                    return Ok(());
                }
                _ => {
                    outer_port.show_error("WebView2 returned no environment");
                    return Ok(());
                }
            };
            crate::gui_log_line(&format!(
                "webview: environment ready after {}ms",
                started.elapsed().as_millis()
            ));
            store_environment(&environment);
            if let Err(error) =
                create_controller(&environment, &state, &outer_port, folder.clone(), false)
            {
                outer_port.show_error(&error.to_string());
            }
            Ok(())
        },
    ));
    let options = environment_options();
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(profile.as_ptr()),
            Some(&options),
            &completed,
        )
    }
    .map_err(|e| e.to_string())
}

/// Creates the controller on the given environment (async); a failure with a pooled environment
/// (`from_cache`) means it died and must be dropped.
fn create_controller(
    environment: &ICoreWebView2Environment,
    state: &Rc<RefCell<EditorClient>>,
    port: &Rc<WindowsPort>,
    folder: PathBuf,
    from_cache: bool,
) -> Result<(), String> {
    let started = std::time::Instant::now();
    let weak = Rc::downgrade(state);
    let outer_port = port.clone();
    let controller_ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let Some(state) = weak.upgrade() else {
                if let Some(controller) = controller {
                    let _ = unsafe { controller.Close() };
                }
                return Ok(());
            };
            if state.borrow().closed {
                if let Some(controller) = controller {
                    let _ = unsafe { controller.Close() };
                }
                return Ok(());
            }
            if let Err(error) = result {
                // Mark the view dead (so the timer rebuilds) and drop the pooled environment.
                crate::gui_log_line(&format!(
                    "webview: controller failed after {}ms (from_cache={from_cache}): {error}",
                    started.elapsed().as_millis()
                ));
                if from_cache {
                    drop_environment();
                    state.borrow_mut().mark_dead("controller creation failed");
                }
                outer_port.show_error(&error.to_string());
                return Ok(());
            }
            let Some(controller) = controller else {
                outer_port.show_error("WebView2 returned no controller");
                return Ok(());
            };
            crate::gui_log_line(&format!(
                "webview: controller ready after {}ms",
                started.elapsed().as_millis()
            ));
            outer_port.attach(controller.clone());
            outer_port.clear_error();
            let dyn_port: Rc<dyn EditorPort> = outer_port.clone();
            state.borrow_mut().set_port(dyn_port);
            if let Err(error) = configure_browser(&state, &outer_port, &controller, &folder) {
                outer_port.show_error(&error.to_string());
            }
            Ok(())
        },
    ));
    let hwnd = port.hwnd.get();
    unsafe { environment.CreateCoreWebView2Controller(hwnd, &controller_ready) }
        .map_err(|e| e.to_string())
}

/// Page died: close the old controller and bootstrap again on the same HWND.
fn rebuild_page(state: &Rc<RefCell<EditorClient>>, port: &Rc<WindowsPort>) -> Result<(), String> {
    let attempt = PAGE_REBUILDS.with(|count| {
        let next = count.get().saturating_add(1);
        count.set(next);
        next
    });
    if attempt > MAX_PAGE_REBUILDS {
        return Err(format!(
            "the embedded page failed {MAX_PAGE_REBUILDS} times in a row; reopen the editor to try again"
        ));
    }
    crate::gui_log_line(&format!(
        "rebuilding the embedded page (attempt {attempt}/{MAX_PAGE_REBUILDS})"
    ));
    // Order: release the port, close the controller, reset the readiness gate.
    port.close();
    state.borrow_mut().reset_page();
    begin_browser(state, port)
}

impl WindowsPort {
    fn attach(&self, controller: ICoreWebView2Controller) {
        *self.controller.borrow_mut() = Some(controller);
        self.bounds.set(None);
    }

    /// Removes the error text.
    fn clear_error(&self) {
        let existing = self.error_window.borrow_mut().take();
        if let Some(window) = existing {
            let _ = unsafe { DestroyWindow(window) };
        }
    }

    /// The host gave this window the focus: the page's focus manager picks the DOM target (last
    /// edited element, active editor surface, neutral anchor). Not `MoveFocus(NEXT)`: that selects
    /// the first tabbable, the File menu button, and the next Space opens it (seen in VEGAS).
    fn focus_page(&self) {
        let controller = self.controller.borrow().clone();
        let Some(controller) = controller else {
            return;
        };
        let Ok(browser) = (unsafe { controller.CoreWebView2() }) else {
            return;
        };
        let script = wide(
            "window.hfsFocus && typeof window.hfsFocus.restore === 'function' ? window.hfsFocus.restore() : (function () { var attempts = 40; function attempt() { if (window.hfsFocus && typeof window.hfsFocus.restore === 'function') { window.hfsFocus.restore(); return true; } var anchor = document.getElementById('hs-app-focus-anchor'); if (anchor) { anchor.focus({ preventScroll: true }); return true; } return false; } if (attempt()) { return true; } var timer = setInterval(function () { attempts -= 1; if (attempt() || attempts <= 0) { clearInterval(timer); } }, 50); return true; })()",
        );
        let handler = ExecuteScriptCompletedHandler::create(Box::new(|result, _| {
            if let Err(error) = result {
                log::warn!("[gui] focus restore script failed: {error}");
            }
            Ok(())
        }));
        if let Err(error) = unsafe { browser.ExecuteScript(PCWSTR(script.as_ptr()), &handler) } {
            log::warn!("[gui] focus restore script could not be started: {error}");
        }
    }

    /// Child size changed: gives the controller the surface from [`content_geometry`].
    fn sync_bounds(&self, hwnd: HWND) {
        let controller = self.controller.borrow().clone();
        let Some(controller) = controller else {
            return;
        };
        let Some(geometry) = editor_geometry(hwnd) else {
            return;
        };
        let (width, height) = geometry.content;
        let scale = geometry.scale;
        let key = (width, height, scale.to_bits());
        let previous = self.bounds.get();
        if previous == Some(key) {
            return;
        }
        let Ok(controller3) = controller.cast::<ICoreWebView2Controller3>() else {
            // Old runtime without BoundsMode: pass the client area as measured.
            let mut bounds = RECT::default();
            let _scope = HostContextScope::enter(hwnd);
            if unsafe { GetClientRect(hwnd, &mut bounds) }.is_ok() {
                let _ = unsafe { controller.SetBounds(bounds) };
            }
            return;
        };
        // Auto-detection off: the scale comes explicitly from [`content_geometry`].
        let _ = unsafe { controller3.SetShouldDetectMonitorScaleChanges(false) };
        let _ = unsafe { controller3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS) };
        let _ = unsafe { controller3.SetRasterizationScale(scale) };
        let bounds = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        if unsafe { controller.SetBounds(bounds) }.is_ok() {
            self.bounds.set(Some(key));
            // Log only on first configuration or a scale change.
            let scale_changed = previous.is_none_or(|previous| previous.2 != key.2);
            if scale_changed {
                let css_width = (f64::from(width) / scale).round() as i32;
                let css_height = (f64::from(height) / scale).round() as i32;
                crate::gui_log_line(&format!(
                    "editor webview bounds: client={}x{} content={width}x{height} \
                     css={css_width}x{css_height} scale={scale:.2} mode=raw-pixels \
                     unaware={}",
                    geometry.client.0, geometry.client.1, geometry.unaware
                ));
            }
        }
    }

    fn set_page_visible(&self, visible: bool) {
        let controller = self.controller.borrow().clone();
        if let Some(controller) = controller {
            let _ = unsafe { controller.SetIsVisible(visible) };
        }
    }
}

/// `COREWEBVIEW2_PROCESS_FAILED_KIND` to a greppable name.
fn process_failed_kind(args: &ICoreWebView2ProcessFailedEventArgs) -> &'static str {
    let mut raw = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
    if unsafe { args.ProcessFailedKind(&mut raw) }.is_err() {
        return "unknown";
    }
    let value = raw.0;
    if value == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0 {
        "render-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE.0 {
        "render-process-unresponsive"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED.0 {
        "browser-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED.0 {
        "gpu-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED.0 {
        "frame-render-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED.0 {
        "utility-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED.0 {
        "sandbox-helper-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED.0 {
        "ppapi-plugin-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED.0 {
        "ppapi-broker-process-exited"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED.0 {
        "unknown-process-exited"
    } else {
        "unknown"
    }
}

/// `COREWEBVIEW2_PROCESS_FAILED_REASON` to a greppable name.
fn process_failed_reason(raw: COREWEBVIEW2_PROCESS_FAILED_REASON) -> &'static str {
    let value = raw.0;
    if value == COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY.0 {
        "out-of-memory"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED.0 {
        "crashed"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED.0 {
        "terminated"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_REASON_UNRESPONSIVE.0 {
        "unresponsive"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED.0 {
        "launch-failed"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_REASON_PROFILE_DELETED.0 {
        "profile-deleted"
    } else if value == COREWEBVIEW2_PROCESS_FAILED_REASON_UNEXPECTED.0 {
        "unexpected"
    } else {
        "unknown"
    }
}

fn configure_browser(
    state: &Rc<RefCell<EditorClient>>,
    port: &Rc<WindowsPort>,
    controller: &ICoreWebView2Controller,
    folder: &std::path::Path,
) -> windows::core::Result<()> {
    let hwnd = port.hwnd.get();
    {
        if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
            let color = COREWEBVIEW2_COLOR {
                A: 255,
                R: EDITOR_BACKGROUND_RGB.0,
                G: EDITOR_BACKGROUND_RGB.1,
                B: EDITOR_BACKGROUND_RGB.2,
            };
            let _ = unsafe { controller2.SetDefaultBackgroundColor(color) };
        }
        // Initial bounds take the WM_SIZE path (the cache is empty, so this applies once).
        port.sync_bounds(hwnd);
        unsafe {
            controller.SetIsVisible(true)?;
        }
    }
    // No `MoveFocus(NEXT)` here either (see `focus_page`). The page isn't loaded yet; if this
    // window has the focus, `NavigationCompleted` restores it.
    let browser = unsafe { controller.CoreWebView2()? };
    // Dropped files arrive via OLE as AdditionalObjects/File.Path.
    if let Ok(external) = controller.cast::<ICoreWebView2Controller4>() {
        unsafe {
            external.SetAllowExternalDrop(true)?;
        }
    }
    let mapping: ICoreWebView2_3 = browser.cast()?;
    let path = wide(&folder.to_string_lossy());
    unsafe {
        mapping.SetVirtualHostNameToFolderMapping(
            w!("hifishifter.invalid"),
            PCWSTR(path.as_ptr()),
            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS,
        )?;
    }
    let settings = unsafe { browser.Settings()? };
    unsafe {
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        // Accelerator keys off, or WebView2 swallows F5, Ctrl+F, ... (design notes); needs
        // `ICoreWebView2Settings3` (WebView2 >= 1.0.864).
        let settings3: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3 =
            settings.cast()?;
        settings3.SetAreBrowserAcceleratorKeysEnabled(false)?;
    }
    let mut token = 0;
    unsafe {
        browser.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    if !CoTaskMemPWSTR::from(uri).to_string().starts_with(ORIGIN) {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        browser.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    // Readiness gate (plan `4.3`): posts before navigation completes are dropped, so the Policy
    // queues; ProcessFailed triggers the rebuild (design notes).
    let weak = Rc::downgrade(state);
    unsafe {
        browser.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let kind = process_failed_kind(&args);
                // Reason and exit code need `...EventArgs2`; older runtimes report the kind only.
                let (reason, exit) = match args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                    Ok(detailed) => {
                        let mut raw = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
                        let reason = if detailed.Reason(&mut raw).is_ok() {
                            process_failed_reason(raw)
                        } else {
                            "unknown"
                        };
                        let mut exit = 0i32;
                        let exit = if detailed.ExitCode(&mut exit).is_ok() {
                            exit
                        } else {
                            0
                        };
                        (reason, exit)
                    }
                    Err(_) => ("unknown", 0),
                };
                if let Some(state) = weak.upgrade() {
                    state.borrow_mut().on_process_failed(kind, reason, exit);
                } else {
                    crate::gui_log_line(&format!(
                        "renderer failed kind={kind} reason={reason} exit=0x{exit:08X}"
                    ));
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    let focus_port = port.clone();
    let weak = Rc::downgrade(state);
    unsafe {
        browser.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut ok = windows::core::BOOL(0);
                let success = args.IsSuccess(&mut ok).is_ok() && ok.as_bool();
                if success {
                    PAGE_REBUILDS.with(|count| count.set(0));
                    if let Some(state) = weak.upgrade() {
                        state.borrow_mut().on_page_ready();
                    }
                    // Loaded: if the keyboard focus was already ours, the page places the DOM
                    // focus.
                    if GetFocus() == focus_port.hwnd.get() {
                        focus_port.focus_page();
                    }
                } else {
                    // Log failures: the status separates "missing resource" from "renderer gone".
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    let status = if args.WebErrorStatus(&mut status).is_ok() {
                        format!("0x{:08X}", status.0)
                    } else {
                        "unknown".to_string()
                    };
                    crate::gui_log_line(&format!("navigation failed status={status}"));
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    let weak = Rc::downgrade(state);
    unsafe {
        browser.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let (Some(state), Some(args)) = (weak.upgrade(), args) else {
                    return Ok(());
                };
                let view_id = {
                    let state = state.borrow();
                    if state.closed {
                        return Ok(());
                    }
                    state.view_id.clone()
                };
                let mut source = PWSTR::null();
                args.Source(&mut source)?;
                if !CoTaskMemPWSTR::from(source).to_string().starts_with(ORIGIN) {
                    return Ok(());
                }
                let mut json = PWSTR::null();
                args.WebMessageAsJson(&mut json)?;
                let text = CoTaskMemPWSTR::from(json).to_string();
                match native_file_request(&args, &view_id, &text) {
                    None => client::on_message(&state, &text),
                    Some(Ok(rewritten)) => client::on_message(&state, &rewritten),
                    Some(Err(reply)) => {
                        state.borrow_mut().post(reply);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    let boot = {
        let state = state.borrow();
        client::bootstrap_json(&state.link, &state.view_id)
    };
    let script = wide(&format!("window.__HFS_PLUGIN_BOOTSTRAP__={boot};"));
    let weak = Rc::downgrade(state);
    let navigate = browser.clone();
    let ready_port = port.clone();
    let ready =
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |result, _| {
            let Some(state) = weak.upgrade() else {
                return Ok(());
            };
            if state.borrow().closed {
                return Ok(());
            }
            if let Err(error) = result {
                ready_port.show_error(&error.to_string());
                return Ok(());
            }
            unsafe {
                navigate.Navigate(w!("https://hifishifter.invalid/plugin.html"))?;
            }
            if let Ok(owner) = state.borrow().link.owner() {
                owner.startup_stage(crate::startup::Stage::Navigation);
            }
            crate::gui_log_line("frontend navigation started (commands pending session binding)");
            Ok(())
        }));
    unsafe { browser.AddScriptToExecuteOnDocumentCreated(PCWSTR(script.as_ptr()), &ready) }
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    use std::ffi::c_void;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};

    /// Verifies the Tab boundary with a real own HWND instead of inferring from the style.
    #[test]
    fn native_editor_is_a_tab_stop_in_its_host_parent() {
        // Fixture parent under PMv2 (aware host plus child window).
        // SAFETY: created and destroyed on this thread only; no user or host window is touched.
        let parent = {
            let _dpi_scope = HostContextScope::force_pm_v2();
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("HiFiShifter focus fixture"),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    1100,
                    720,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .unwrap()
        };
        let host = WindowsHost::attach(parent.0 as usize, 1100, 720, Arc::new(Default::default()))
            .unwrap();
        let child = HWND(host.key.hwnd as *mut c_void);
        // `SetFocus` needs an active window on the thread; if the session refuses activation, the
        // focus-delivery assertions are skipped (Tab reachability does not depend on it).
        let previous_active = unsafe { SetActiveWindow(parent) }.ok();
        let can_take_activation = unsafe { GetActiveWindow() } == parent;
        if !can_take_activation {
            eprintln!(
                "[focus_tests] 本会话不允许本进程激活窗口，跳过焦点投递断言（Tab 顺序断言仍执行）"
            );
        }
        // `GetNextDlgTabItem` falls back to the first child, so check the tab stop style too.
        let tab_stop = unsafe { GetWindowLongPtrW(child, GWL_STYLE) } as u32 & WS_TABSTOP.0 != 0;
        let key = host.key;
        assert!(
            std::thread::spawn(move || key.focus().is_err())
                .join()
                .unwrap(),
            "不能从非UI线程触碰宿主焦点"
        );
        let focus_result = key.focus();
        let focused = unsafe { GetFocus() };
        // SAFETY: both windows are alive on this thread; a query only.
        let target = unsafe { GetNextDlgTabItem(parent, None, false) }.ok();
        drop(host);
        assert!(key.focus().is_err(), "关闭后的窗口租约不能再夺取焦点");
        if let Some(previous) = previous_active {
            // SAFETY: restores this thread's previous active window.
            let _ = unsafe { SetActiveWindow(previous) };
        }
        // SAFETY: cleans up the test's parent window; the child is already gone.
        unsafe { DestroyWindow(parent) }.unwrap();
        assert!(
            tab_stop,
            "真实编辑器HWND必须接受宿主Tab停留，不能依赖导航的首child回退"
        );
        if can_take_activation {
            assert!(
                focus_result.is_ok(),
                "首次无旧焦点时仍应成功: {focus_result:?}"
            );
            assert_eq!(focused, child, "宿主焦点请求必须进入自有窗口");
        }
        assert_eq!(target, Some(child), "宿主Tab顺序必须能到达真实编辑器子窗口");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: a re-entrant update is skipped instead of panicking.
    #[test]
    fn a_reentrant_update_is_skipped_instead_of_panicking() {
        let cell = RefCell::new(0_u32);
        {
            let _held = cell.borrow_mut();
            assert!(
                try_update(&cell, |value| *value += 1).is_none(),
                "借用被占时不得 panic，只能跳过"
            );
        }
        assert_eq!(*cell.borrow(), 0, "跳过的更新不能留下半个状态");
        assert_eq!(
            try_update(&cell, |value| {
                *value += 1;
                *value
            }),
            Some(1),
            "借用可用时更新必须照常生效"
        );
    }
}

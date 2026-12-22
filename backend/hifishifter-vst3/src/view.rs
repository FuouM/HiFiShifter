//! Native VST3 view ABI implemented against the locked iplugview.h; touches only its own child
//! window.
//!
//! Design notes: docs/backend/hifishifter-vst3/view.md
use hifishifter_plugin::vst3_abi::{
    iid_matches, TResult, UnknownVtbl, K_INVALID_ARGUMENT, K_NO_INTERFACE, K_RESULT_FALSE,
    K_RESULT_OK,
};
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::{c_char, c_void, CStr};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

const IID_VIEW: [u32; 4] = [0x5BC32507, 0xD06049EA, 0xA6151B52, 0x2B755B29];
const IID_UNKNOWN: [u32; 4] = [0, 0, 0xC0000000, 0x46];

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct ViewRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
impl Default for ViewRect {
    fn default() -> Self {
        Self {
            left: 0,
            top: 0,
            right: hifishifter_plugin::editor::gui::EDITOR_DEFAULT_SIZE.0 as i32,
            bottom: hifishifter_plugin::editor::gui::EDITOR_DEFAULT_SIZE.1 as i32,
        }
    }
}
impl ViewRect {
    /// Guards against subtraction overflow and extreme host sizes; physical pixels, the host DPI
    /// policy is not modified.
    fn dimensions(&self) -> Option<(i32, i32)> {
        let width = self.right.checked_sub(self.left)?;
        let height = self.bottom.checked_sub(self.top)?;
        let (min_w, min_h) = hifishifter_plugin::editor::gui::EDITOR_MIN_SIZE;
        let (max_w, max_h) = hifishifter_plugin::editor::gui::EDITOR_MAX_SIZE;
        ((min_w as i32..=max_w as i32).contains(&width)
            && (min_h as i32..=max_h as i32).contains(&height))
        .then_some((width, height))
    }
}

#[repr(C)]
struct ViewVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> TResult,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    platform: unsafe extern "system" fn(*mut c_void, *const c_char) -> TResult,
    attached: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_char) -> TResult,
    removed: unsafe extern "system" fn(*mut c_void) -> TResult,
    wheel: unsafe extern "system" fn(*mut c_void, f32) -> TResult,
    key_down: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> TResult,
    key_up: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> TResult,
    get_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> TResult,
    on_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> TResult,
    focus: unsafe extern "system" fn(*mut c_void, u8) -> TResult,
    set_frame: unsafe extern "system" fn(*mut c_void, *mut c_void) -> TResult,
    can_resize: unsafe extern "system" fn(*mut c_void) -> TResult,
    constrain: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> TResult,
}

#[derive(Default)]
struct ViewState {
    rect: ViewRect,
    frame: usize,
    attaching: bool,
    generation: u64,
    /// Platform view handle. `None` = not attached yet or already removed. `Rc`, not `Box`:
    /// callers clone it out and release the view lock before calling it (host re-entry).
    native: Option<Rc<dyn hifishifter_plugin::editor::gui::EditorHost>>,
}
#[repr(C)]
struct View {
    vtbl: *const ViewVtbl,
    refs: AtomicU32,
    state: Mutex<ViewState>,
    link: std::sync::Arc<hifishifter_plugin::editor::EditorLink>,
}

/// Returns an IPlugView with an owning host reference; instance routing is wired later by
/// the connection.
#[cfg(test)]
fn create_view() -> *mut c_void {
    create_view_with_link(std::sync::Arc::new(Default::default()))
}
/// Each FX view inherits its real controller connection; no global instance search.
pub(crate) fn create_view_with_link(
    link: std::sync::Arc<hifishifter_plugin::editor::EditorLink>,
) -> *mut c_void {
    Box::into_raw(Box::new(View {
        vtbl: &VTBL,
        refs: AtomicU32::new(1),
        state: Mutex::new(ViewState::default()),
        link,
    }))
    .cast()
}

/// A panic in the UI ABI must not cross FFI and kill the host; errors become explicit failures.
fn boundary(f: impl FnOnce() -> TResult) -> TResult {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(K_RESULT_FALSE)
}
unsafe fn view<'a>(this: *mut c_void) -> &'a View {
    unsafe { &*this.cast::<View>() }
}
unsafe extern "system" fn query(
    this: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if out.is_null() || this.is_null() {
                return K_INVALID_ARGUMENT;
            }
            unsafe {
                *out = std::ptr::null_mut();
            }
            if unsafe { iid_matches(iid, IID_VIEW) || iid_matches(iid, IID_UNKNOWN) } {
                unsafe {
                    add_ref(this);
                    *out = this;
                }
                K_RESULT_OK
            } else {
                K_NO_INTERFACE
            }
        })
    }
}
unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            unsafe { view(this) }.refs.fetch_add(1, Ordering::Relaxed) + 1
        })
    }
}
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(0, || {
            let previous = unsafe { view(this) }.refs.fetch_sub(1, Ordering::AcqRel);
            if previous == 1 {
                unsafe {
                    drop(Box::from_raw(this.cast::<View>()));
                }
            }
            previous - 1
        })
    }
}
unsafe extern "system" fn platform(_this: *mut c_void, kind: *const c_char) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if kind.is_null() {
                return K_INVALID_ARGUMENT;
            }
            let kind = unsafe { CStr::from_ptr(kind) }.to_bytes();
            // Logged because "which platform type the host asked about" is the first scene of an
            // empty panel; rate limited per type.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                &format!("gui.platform.{}", String::from_utf8_lossy(kind)),
                format_args!(
                    "[gui] host asked platform type {:?}",
                    String::from_utf8_lossy(kind)
                ),
            );
            #[cfg(windows)]
            if kind == b"HWND" {
                return K_RESULT_OK;
            }
            // macOS: the host gives an `NSView*`, coordinates are logical points (iplugview.h).
            #[cfg(target_os = "macos")]
            if kind == b"NSView" {
                return K_RESULT_OK;
            }
            // Linux: an X11 Window ID with XEmbed support, coordinates are physical pixels.
            #[cfg(all(unix, not(target_os = "macos")))]
            if kind == b"X11EmbedWindowID" {
                return K_RESULT_OK;
            }
            // Wayland (SDK 3.8 `WaylandSurfaceID`): accepted but only as a floating window, since
            // WebKitGTK cannot render into an external `wl_surface` (plan `6.9`; see
            // `GuiFidelity::FloatingWindow`).
            #[cfg(all(unix, not(target_os = "macos")))]
            if kind == b"WaylandSurfaceID" {
                return K_RESULT_OK;
            }
            K_RESULT_FALSE
        })
    }
}

unsafe extern "system" fn attached(
    this: *mut c_void,
    parent: *mut c_void,
    kind: *const c_char,
) -> TResult {
    let _guard = EnterExit::new("attached");
    if parent.is_null() || unsafe { platform(this, kind) } != K_RESULT_OK {
        // Logged: the host gave an unknown platform type (or an empty parent); evidence that the
        // host wanted a window and we refused.
        hifishifter_plugin::gui_log_line(&format!(
            "attached rejected: parent={:?} type={:?}",
            parent,
            if kind.is_null() {
                "<null>".to_string()
            } else {
                unsafe { CStr::from_ptr(kind) }
                    .to_string_lossy()
                    .into_owned()
            }
        ));
        return K_INVALID_ARGUMENT;
    }
    hifishifter_plugin::gui_log_line(&format!(
        "attached: parent=0x{:x} type={:?}",
        parent as usize,
        unsafe { CStr::from_ptr(kind) }.to_string_lossy()
    ));
    boundary(|| {
        let (width, height, generation) = {
            let mut state = unsafe { view(this) }.state.lock_or_recover();
            if state.native.is_some() || state.attaching {
                return K_RESULT_FALSE;
            }
            let Some((width, height)) = state.rect.dimensions() else {
                return K_INVALID_ARGUMENT;
            };
            state.attaching = true;
            state.generation = state.generation.wrapping_add(1);
            (width, height, state.generation)
        };
        // Creating the native view notifies the host synchronously (WM_PARENTNOTIFY, XEmbed
        // handshake): the view lock must not be held. The parent is embeddable, or we can only
        // open our own window (Wayland).
        let embedded = unsafe { CStr::from_ptr(kind) }.to_bytes() == b"X11EmbedWindowID";
        // Host `IPlugFrame*`: Linux queries `Linux::IRunLoop` through it (see gui/linux.rs), the
        // other platforms ignore it. Typical hosts call `setFrame` before `attached`.
        let frame = {
            let state = unsafe { view(this) }.state.lock_or_recover();
            state.frame
        };
        let native = hifishifter_plugin::editor::gui::create_for(
            parent as usize,
            width,
            height,
            embedded,
            frame,
            unsafe { view(this) }.link.clone(),
        );
        let mut state = unsafe { view(this) }.state.lock_or_recover();
        // The host may have removed (or re-attached) during creation: this result is then stale.
        if state.generation != generation || !state.attaching {
            drop(state);
            drop(native);
            return K_RESULT_FALSE;
        }
        state.attaching = false;
        match native {
            // `Unavailable` is a conclusion, not an error: `attached` must honestly return failure,
            // else the host thinks the panel holds a usable editor (plan §3.4).
            Ok(host)
                if matches!(
                    host.fidelity(),
                    hifishifter_plugin::editor::gui::GuiFidelity::Unavailable(_)
                ) =>
            {
                let reason = host.fidelity().as_str();
                drop(state);
                drop(host);
                hifishifter_plugin::gui_log_line(&format!("no embedded editor: {reason}"));
                K_RESULT_FALSE
            }
            Ok(host) => {
                let fidelity = host.fidelity();
                state.native = Some(host);
                drop(state);
                hifishifter_plugin::gui_log_line(&format!(
                    "editor view attached ({})",
                    fidelity.as_str()
                ));
                // Separate line: a floating window is a lossy degradation (pump not on the host
                // thread, coarser Undo merging); key clue for "one undo goes back two steps".
                if matches!(
                    fidelity,
                    hifishifter_plugin::editor::gui::GuiFidelity::FloatingWindow
                ) {
                    hifishifter_plugin::gui_log_line(
                        "running on a private GUI thread; host undo coalescing degraded",
                    );
                }
                K_RESULT_OK
            }
            Err(error) => {
                drop(state);
                hifishifter_plugin::log_line(&format!("IPlugView attach failed: {error}"));
                K_RESULT_FALSE
            }
        }
    })
}

unsafe extern "system" fn removed(this: *mut c_void) -> TResult {
    let _guard = EnterExit::new("removed");
    boundary(|| {
        // Move out of the lock first, then close: DestroyWindow/COM Close may re-enter the host.
        let native = {
            let mut state = unsafe { view(this) }.state.lock_or_recover();
            state.generation = state.generation.wrapping_add(1);
            state.attaching = false;
            state.native.take()
        };
        if let Some(host) = &native {
            host.close();
        }
        drop(native);
        K_RESULT_OK
    })
}

unsafe extern "system" fn wheel(_this: *mut c_void, _distance: f32) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_RESULT_FALSE)
    }
}
/// Recognizes shared edit keys by the locked SDK kCommandKey/ASCII virtual-key convention without
/// consuming other host shortcuts.
fn edit_key(key: u16, code: i16, mods: i16) -> Option<char> {
    if mods & 4 == 0 || mods & 2 != 0 {
        return None;
    }
    let character = if key == 0 && code >= 128 {
        code as u16 - 128 + 0x30
    } else if (1..=26).contains(&key) {
        key + b'a' as u16 - 1
    } else {
        key
    };
    let character = char::from_u32(character as u32)?.to_ascii_lowercase();
    matches!(character, 'c' | 'x' | 'v' | 'z' | 'y').then_some(character)
}
/// Host-delivered edit keys go through in-instance messages to the GUI focus, user key bindings
/// and the undo/paste paths.
unsafe fn forward_edit_key(
    this: *mut c_void,
    key: u16,
    code: i16,
    mods: i16,
    down: bool,
) -> TResult {
    boundary(|| {
        if let Some(character) = edit_key(key, code, if down { mods } else { mods | 4 }) {
            let native = {
                let state = unsafe { view(this) }.state.lock_or_recover();
                state.native.clone()
            };
            if let Some(host) = native {
                if host.forward_edit_key(character, mods, down) {
                    return K_RESULT_OK;
                }
            }
        }
        K_RESULT_FALSE
    })
}
unsafe extern "system" fn key_down(this: *mut c_void, key: u16, code: i16, mods: i16) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || unsafe {
            forward_edit_key(this, key, code, mods, true)
        })
    }
}
unsafe extern "system" fn key_up(this: *mut c_void, key: u16, code: i16, mods: i16) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || unsafe {
            forward_edit_key(this, key, code, mods, false)
        })
    }
}
/// Entry guard: one debug line on entry and one on leave, so a frozen host leaves the log at the
/// last entry without a matching leave. Rate limiting and level rationale: see the design notes.
struct EnterExit(&'static str);

impl EnterExit {
    fn new(name: &'static str) -> Self {
        // Debug, not "Info + rate limit": per-callback enter/leave is pure tracing controlled by
        // the log level (`HIFISHIFTER_LOG=debug`).
        log::trace!("-> {name}");
        Self(name)
    }
}

impl Drop for EnterExit {
    fn drop(&mut self) {
        // Separate keys for enter and leave, so "last entry without a leave" stays readable.
        log::trace!("<- {}", self.0);
    }
}

unsafe extern "system" fn get_size(this: *mut c_void, rect: *mut ViewRect) -> TResult {
    // Host-thread pump: view callbacks arrive on the host model/UI thread, one of the two entries
    // for `host::marshal` (see the design notes).
    hifishifter_plugin::editor::pump_host_thread();
    let _guard = EnterExit::new("get_size");
    if rect.is_null() {
        return K_INVALID_ARGUMENT;
    }
    boundary(|| {
        unsafe {
            *rect = view(this).state.lock_or_recover().rect;
        }
        K_RESULT_OK
    })
}
unsafe extern "system" fn on_size(this: *mut c_void, rect: *mut ViewRect) -> TResult {
    // Host-thread pump: view callbacks arrive on the host model/UI thread, one of the two entries
    // for `host::marshal` (see the design notes).
    hifishifter_plugin::editor::pump_host_thread();
    let _guard = EnterExit::new("on_size");
    if rect.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let new = unsafe { *rect };
    // Record the new rectangle first, then do anything that can fail, and always return
    // `K_RESULT_OK`: the host converges on a size by `getSize` / `onSize` round trips, and an early
    // return that leaves `state.rect` stale makes the host retry forever on its UI thread (see the
    // design notes).
    {
        let mut state = unsafe { view(this) }.state.lock_or_recover();
        state.rect = new;
    }
    let Some((width, height)) = new.dimensions() else {
        // Invalid rectangle (non-positive size): already recorded, the host corrects next round.
        return K_RESULT_OK;
    };
    boundary(|| {
        let native = {
            let state = unsafe { view(this) }.state.lock_or_recover();
            state.native.clone()
        };
        if let Some(host) = native {
            // When the pump is not on the host thread (floating window) this is the only beat the
            // host still comes back on.
            host.host_tick();
            if let Err(error) = host.resize(width, height) {
                // Not a failure: the host would retry to death. Log the reason, return success.
                hifishifter_plugin::log_line(&format!("IPlugView resize failed: {error}"));
            }
        }
        K_RESULT_OK
    })
}

/// Enters the own WebView when the host explicitly delivers focus; focus ownership after the host
/// loses focus is not changed.
unsafe extern "system" fn focus(this: *mut c_void, focused: u8) -> TResult {
    if focused == 0 {
        return K_RESULT_OK;
    }
    boundary(|| {
        let native = {
            let state = unsafe { view(this) }.state.lock_or_recover();
            state.native.clone()
        };
        if let Some(host) = native {
            host.host_tick();
            if let Err(error) = host.focus() {
                hifishifter_plugin::log_line(&format!("IPlugView focus failed: {error}"));
                return K_RESULT_FALSE;
            }
        }
        K_RESULT_OK
    })
}

unsafe fn frame_add(frame: usize) {
    if frame != 0 {
        let ptr = frame as *mut c_void;
        unsafe {
            ((**ptr.cast::<*const UnknownVtbl>()).add)(ptr);
        }
    }
}
unsafe fn frame_release(frame: usize) {
    if frame != 0 {
        let ptr = frame as *mut c_void;
        unsafe {
            ((**ptr.cast::<*const UnknownVtbl>()).release)(ptr);
        }
    }
}
unsafe extern "system" fn set_frame(this: *mut c_void, frame: *mut c_void) -> TResult {
    let _guard = EnterExit::new("set_frame");
    boundary(|| {
        unsafe {
            frame_add(frame as usize);
        }
        let old = {
            let mut state = unsafe { view(this) }.state.lock_or_recover();
            std::mem::replace(&mut state.frame, frame as usize)
        };
        unsafe {
            frame_release(old);
        }
        // A changed host frame (instance swap / re-docking) is also a "host is back" beat.
        let native = {
            let state = unsafe { view(this) }.state.lock_or_recover();
            state.native.clone()
        };
        if let Some(host) = native {
            host.host_tick();
        }
        K_RESULT_OK
    })
}
unsafe extern "system" fn can_resize(_this: *mut c_void) -> TResult {
    // Host-thread pump: view callbacks arrive on the host model/UI thread, one of the two entries
    // for `host::marshal` (see the design notes).
    hifishifter_plugin::editor::pump_host_thread();
    let _guard = EnterExit::new("can_resize");
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        // Probe: HIFISHIFTER_FIXED_SIZE=1 declares "not resizable" so the host skips size
        // negotiation entirely.
        if std::env::var("HIFISHIFTER_FIXED_SIZE").is_ok_and(|value| value.trim() == "1") {
            return K_RESULT_FALSE;
        }
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || K_RESULT_OK)
    }
}
unsafe extern "system" fn constrain(_this: *mut c_void, rect: *mut ViewRect) -> TResult {
    {
        // FFI guard: host-called entry, a panic crossing the boundary aborts (thread-model.md).
        hifishifter_plugin_core::guard_ffi(K_RESULT_FALSE, || {
            if rect.is_null() {
                return K_INVALID_ARGUMENT;
            }
            let rect = unsafe { &mut *rect };
            let (Some(width), Some(height)) = (
                rect.right.checked_sub(rect.left),
                rect.bottom.checked_sub(rect.top),
            ) else {
                return K_INVALID_ARGUMENT;
            };
            if width <= 0 || height <= 0 {
                return K_INVALID_ARGUMENT;
            }
            let (Some(right), Some(bottom)) = (
                rect.left.checked_add(width.clamp(
                    hifishifter_plugin::editor::gui::EDITOR_MIN_SIZE.0 as i32,
                    hifishifter_plugin::editor::gui::EDITOR_MAX_SIZE.0 as i32,
                )),
                rect.top.checked_add(height.clamp(
                    hifishifter_plugin::editor::gui::EDITOR_MIN_SIZE.1 as i32,
                    hifishifter_plugin::editor::gui::EDITOR_MAX_SIZE.1 as i32,
                )),
            ) else {
                return K_INVALID_ARGUMENT;
            };
            rect.right = right;
            rect.bottom = bottom;
            K_RESULT_OK
        })
    }
}
impl Drop for View {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        drop(state.native.take());
        unsafe {
            frame_release(std::mem::take(&mut state.frame));
        }
    }
}
static VTBL: ViewVtbl = ViewVtbl {
    query,
    add_ref,
    release,
    platform,
    attached,
    removed,
    wheel,
    key_down,
    key_up,
    get_size,
    on_size,
    focus,
    set_frame,
    can_resize,
    constrain,
};

#[cfg(test)]
mod tests {
    use super::*;
    /// When REAPER delivers Unicode/control characters/SDK virtual keys, the same Ctrl+V reaches
    /// the same parameter paste entry.
    #[test]
    fn host_edit_keys_follow_sdk_modifiers_and_character_encodings() {
        for key in [b'v' as u16, b'V' as u16, 22] {
            assert_eq!(edit_key(key, 0, 4), Some('v'));
        }
        assert_eq!(edit_key(0, 166, 4), Some('v'));
        assert_eq!(edit_key(b'z' as u16, 0, 5), Some('z'));
        assert_eq!(edit_key(b'y' as u16, 0, 4), Some('y'));
        assert_eq!(edit_key(b'v' as u16, 0, 0), None);
        assert_eq!(edit_key(b'v' as u16, 0, 6), None);
        assert_eq!(edit_key(32, 0, 4), None);
    }
    #[test]
    fn actual_view_vtable_has_safe_size_and_lifetime_contracts() {
        let ptr = create_view();
        let table = unsafe { &**ptr.cast::<*const ViewVtbl>() };
        let mut rect = ViewRect::default();
        unsafe {
            assert_eq!((table.get_size)(ptr, &mut rect), K_RESULT_OK);
            assert_eq!(rect.dimensions(), Some((1100, 720)));
            assert_eq!(
                (table.on_size)(ptr, std::ptr::null_mut()),
                K_INVALID_ARGUMENT
            );
            // `K_RESULT_OK`, not `K_INVALID_ARGUMENT`: the contract is "record, apply best effort,
            // always return OK", so an invalid rectangle is read back unchanged by `getSize`.
            rect.right = i32::MIN;
            assert_eq!((table.on_size)(ptr, &mut rect), K_RESULT_OK);
            let mut echoed = ViewRect::default();
            assert_eq!((table.get_size)(ptr, &mut echoed), K_RESULT_OK);
            assert_eq!(echoed.dimensions(), None);
            // `NSView` is accepted on macOS (it is the native parent type) and
            // rejected elsewhere; `HWND` is the exact inverse.  The old test
            // pinned `NSView` to `K_RESULT_FALSE` unconditionally, which only
            // passed on Windows/Linux — on both macOS legs it failed with
            // `left: 0, right: 1` after ~180 otherwise-green tests.  Assert the
            // platform contract instead of one platform's answer.
            #[cfg(target_os = "macos")]
            assert_eq!((table.platform)(ptr, c"NSView".as_ptr()), K_RESULT_OK);
            #[cfg(not(target_os = "macos"))]
            assert_eq!((table.platform)(ptr, c"NSView".as_ptr()), K_RESULT_FALSE);
            assert_eq!(
                (table.platform)(ptr, c"HWND".as_ptr()),
                if cfg!(windows) {
                    K_RESULT_OK
                } else {
                    K_RESULT_FALSE
                }
            );
            assert_eq!(
                (table.attached)(ptr, std::ptr::null_mut(), c"HWND".as_ptr()),
                K_INVALID_ARGUMENT
            );
            assert_eq!((table.key_down)(ptr, 32, 0, 0), K_RESULT_FALSE);
            assert_eq!((table.removed)(ptr), K_RESULT_OK);
            assert_eq!((table.removed)(ptr), K_RESULT_OK);
            assert_eq!((table.add_ref)(ptr), 2);
            assert_eq!((table.release)(ptr), 1);
            assert_eq!((table.release)(ptr), 0);
        }
        assert_eq!(std::mem::size_of::<ViewRect>(), 16);
    }
    #[test]
    fn constraints_enlarge_small_size_but_refuse_overflow() {
        let mut rect = ViewRect {
            left: 10,
            top: 20,
            right: 30,
            bottom: 40,
        };
        unsafe {
            assert_eq!(constrain(std::ptr::null_mut(), &mut rect), K_RESULT_OK);
        }
        assert_eq!((rect.right, rect.bottom), (650, 420));
        rect.left = i32::MIN;
        rect.right = i32::MAX;
        unsafe {
            assert_eq!(
                constrain(std::ptr::null_mut(), &mut rect),
                K_INVALID_ARGUMENT
            );
        }
    }
}

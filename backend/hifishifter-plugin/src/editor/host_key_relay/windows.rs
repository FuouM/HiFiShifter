//! Windows primitive: reposts a key to the message queue of the host top-level window.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/host_key_relay/windows.md

use super::{EscapeError, Fidelity, HostKeyEscape, KeyCode, Stroke, TargetKind};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, MapVirtualKeyW, SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
    VK_ADD, VK_BACK, VK_CONTROL, VK_DECIMAL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_INSERT, VK_LEFT, VK_MENU, VK_MULTIPLY, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_SPACE, VK_SUBTRACT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, IsChild,
    IsWindow, IsWindowVisible, PostMessageW, SetForegroundWindow, GA_ROOT, GA_ROOTOWNER,
    GUITHREADINFO, WM_KEYDOWN, WM_KEYUP,
};

pub(crate) struct WindowsEscape;

impl HostKeyEscape for WindowsEscape {
    fn fidelity(&self) -> Fidelity {
        Fidelity::Synthetic
    }

    fn escape(
        &mut self,
        window: usize,
        previous: Option<usize>,
        stroke: &Stroke,
        prefer_injected: bool,
    ) -> Result<(TargetKind, Fidelity), EscapeError> {
        // `Meta` (Win key) is never sent out: it has system-level side effects.
        if stroke.meta {
            return Err(EscapeError::UnsupportedKey);
        }
        let key = virtual_key(stroke.code).ok_or(EscapeError::UnsupportedKey)?;
        let editor = HWND(window as *mut core::ffi::c_void);
        let host = host_window(editor)?;
        let previous = previous
            .filter(|raw| *raw != 0)
            .map(|raw| HWND(raw as *mut core::ffi::c_void));
        let (target, kind) = keyboard_target(editor, host, previous)?;
        // SAFETY: both handles come from this process's window tree; pure queries.
        if !unsafe { IsWindowVisible(target) }.as_bool() {
            // Posting to an invisible window goes nowhere.
            return Err(EscapeError::NoHostWindow);
        }
        // Foreground need only belong to the host window tree (see the design notes).
        if !belongs_to_host_tree(unsafe { GetForegroundWindow() }, editor, host) {
            // Another application is in the foreground: the key could land on it.
            return Err(EscapeError::NotForeground);
        }
        // One line answers "container or main window" from a single session.
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "hostKeyRelay.target",
            format_args!(
                "[relay] target={} hwnd={:#x} class={} parent={:#x}",
                kind.as_str(),
                target.0 as usize,
                window_class(target),
                unsafe { GetAncestor(target, GA_ROOT) }.0 as usize,
            ),
        );
        // Synthetic is doomed when it already failed for this key (`prefer_injected`) or a modifier
        // is held (`PostMessage` leaves key state); otherwise cheap first.
        if prefer_injected || !stroke.is_bare() {
            match inject_stroke(editor, target, key, stroke) {
                Ok(()) => return Ok((kind, Fidelity::Injected)),
                // A chord has no second path: synthetic would send a wrong key.
                Err(error) if !stroke.is_bare() => return Err(error),
                Err(_) => {}
            }
        }
        post_stroke(target, key, stroke)?;
        Ok((kind, Fidelity::Synthetic))
    }

    fn focus_host(&mut self, window: usize, previous: Option<usize>) -> Result<(), EscapeError> {
        let editor = HWND(window as *mut core::ffi::c_void);
        let host = host_window(editor)?;
        let target = previous
            .map(|raw| HWND(raw as *mut core::ffi::c_void))
            .filter(|candidate| focus_target_belongs_to(*candidate, editor, host))
            .unwrap_or(host);
        hand_focus(target, editor)
    }
}

/// The host window that really handles user shortcuts (`GA_ROOTOWNER`, else `GA_ROOT`).
fn host_window(editor: HWND) -> Result<HWND, EscapeError> {
    // SAFETY: pure query returning an ancestor handle in this thread's window tree.
    let owner = unsafe { GetAncestor(editor, GA_ROOTOWNER) };
    let host = if owner.0.is_null() || owner == editor {
        // SAFETY: same.
        unsafe { GetAncestor(editor, GA_ROOT) }
    } else {
        owner
    };
    if host.0.is_null() || host == editor {
        return Err(EscapeError::NoHostWindow);
    }
    Ok(host)
}
/// The host window that will receive the key: `Focus`, `PreviousFocus`, then `RootOwner`.
fn keyboard_target(
    editor: HWND,
    host: HWND,
    previous: Option<HWND>,
) -> Result<(HWND, TargetKind), EscapeError> {
    // 1) Focus outside our subtree: where the user's key would go now.
    if let Some(focused) = focused_window(host) {
        // SAFETY: pure query.
        let ours = focused == editor || unsafe { IsChild(editor, focused) }.as_bool();
        if !ours && belongs_to_host_tree(focused, editor, host) {
            return Ok((focused, TargetKind::Focus));
        }
    }
    // 2) Focus inside our subtree: the previous host focus window.
    if let Some(previous) = previous {
        if focus_target_belongs_to(previous, editor, host) {
            return Ok((previous, TargetKind::PreviousFocus));
        }
    }
    // 3) Fallback: top of the owner chain.
    Ok((host, TargetKind::RootOwner))
}
/// Window class name for diagnostics (`?` when unreadable).
fn window_class(window: HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut buffer = [0u16; 256];
    // SAFETY: pure query; the buffer length is passed in elements.
    let len = unsafe { GetClassNameW(window, &mut buffer) };
    if len <= 0 {
        return "?".to_owned();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

fn focused_window(host: HWND) -> Option<HWND> {
    // SAFETY: pure query.
    let thread = unsafe { GetWindowThreadProcessId(host, None) };
    if thread == 0 {
        return None;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: pure query; `cbSize` is set to the struct size.
    if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_err() {
        return None;
    }
    (!info.hwndFocus.0.is_null()).then_some(info.hwndFocus)
}

/// Whether the foreground window is in the host's window tree (not an equality test).
fn belongs_to_host_tree(foreground: HWND, editor: HWND, host: HWND) -> bool {
    if foreground.0.is_null() || host.0.is_null() {
        return false;
    }
    if foreground == host || foreground == editor {
        return true;
    }
    // SAFETY: all pure queries.
    unsafe {
        IsChild(host, foreground).as_bool()
            || GetAncestor(foreground, GA_ROOTOWNER) == host
            || GetAncestor(foreground, GA_ROOT) == host
    }
}

/// Whether the recorded "previous focus window" can still be a target (alive, not ours, same
/// owner tree).
fn focus_target_belongs_to(candidate: HWND, editor: HWND, host: HWND) -> bool {
    // SAFETY: all pure queries.
    unsafe {
        if !IsWindow(Some(candidate)).as_bool() {
            return false;
        }
        if candidate == editor || IsChild(editor, candidate).as_bool() {
            return false;
        }
        let candidate_root = GetAncestor(candidate, GA_ROOTOWNER);
        candidate_root == host || GetAncestor(candidate, GA_ROOT) == host
    }
}

/// Gives focus to `target` and verifies it landed on the host side (see the design notes).
fn hand_focus(target: HWND, editor: HWND) -> Result<(), EscapeError> {
    // SAFETY: Win32 queries and focus calls only; handles come from this process's window tree.
    unsafe {
        let current = GetCurrentThreadId();
        let target_thread = GetWindowThreadProcessId(target, None);
        let attached = target_thread != 0
            && target_thread != current
            && AttachThreadInput(current, target_thread, true).as_bool();
        let _ = SetForegroundWindow(target);
        let result = SetFocus(Some(target));
        if attached {
            let _ = AttachThreadInput(current, target_thread, false);
        }
        let focused = GetFocus();
        let landed = !focused.0.is_null()
            && focused != editor
            && !IsChild(editor, focused).as_bool()
            && (focused == target || IsChild(target, focused).as_bool());
        if landed {
            return Ok(());
        }
        // On failure keep the Win32 error in the structured reason, not just a boolean.
        result.map(|_| ()).map_err(|_| EscapeError::PostFailed)?;
        Err(EscapeError::PostFailed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct VirtualKey {
    code: u16,
    scan: u32,
    extended: bool,
}

/// DOM `code` to virtual key code by direct table lookup; outside the table is `None`.
fn virtual_key(code: KeyCode) -> Option<VirtualKey> {
    let (key, extended) = match code.as_str() {
        "Space" => (VK_SPACE, false),
        "Enter" => (VK_RETURN, false),
        "Tab" => (VK_TAB, false),
        "Escape" => (VK_ESCAPE, false),
        "Backspace" => (VK_BACK, false),
        "Insert" => (VK_INSERT, true),
        "Delete" => (VK_DELETE, true),
        "Home" => (VK_HOME, true),
        "End" => (VK_END, true),
        "PageUp" => (VK_PRIOR, true),
        "PageDown" => (VK_NEXT, true),
        "ArrowLeft" => (VK_LEFT, true),
        "ArrowUp" => (VK_UP, true),
        "ArrowRight" => (VK_RIGHT, true),
        "ArrowDown" => (VK_DOWN, true),
        // Numpad: some keys share the main keyboard VK; the extended bit tells them apart.
        "NumpadEnter" => (VK_RETURN, true),
        "NumpadAdd" => (VK_ADD, false),
        "NumpadSubtract" => (VK_SUBTRACT, false),
        "NumpadMultiply" => (VK_MULTIPLY, false),
        "NumpadDivide" => (VK_DIVIDE, true),
        "NumpadDecimal" => (VK_DECIMAL, false),
        other => {
            // F1-F24 (from 0x70) and Numpad0-9 (from 0x60) are contiguous VK ranges.
            if let Some(number) = other
                .strip_prefix('F')
                .and_then(|rest| rest.parse::<u16>().ok())
            {
                if !(1..=24).contains(&number) {
                    return None;
                }
                (VIRTUAL_KEY(0x70 + number - 1), false)
            } else {
                let digit = other
                    .strip_prefix("Numpad")
                    .and_then(|rest| rest.parse::<u16>().ok())?;
                if digit > 9 {
                    return None;
                }
                (VIRTUAL_KEY(0x60 + digit), false)
            }
        }
    };
    Some(VirtualKey {
        code: key.0,
        scan: scan_code(key),
        extended,
    })
}

/// Virtual key code to scan code (set 1); 0 when unreadable.
fn scan_code(key: VIRTUAL_KEY) -> u32 {
    // SAFETY: pure query without side effects.
    (unsafe { MapVirtualKeyW(u32::from(key.0), MAPVK_VK_TO_VSC) }) & 0xff
}

/// Builds the `lParam` of `WM_KEYDOWN` / `WM_KEYUP`: bits 0-15 repeat, 16-23 scan code, 24
/// extended, 30 previous state, 31 transition. Built in `u32` so bit 31 is not sign-extended.
fn key_lparam(key: VirtualKey, up: bool) -> isize {
    let repeat: u32 = 1;
    let scan = (key.scan & 0xff) << 16;
    let extended = u32::from(key.extended) << 24;
    let previous = u32::from(up) << 30;
    let transition = u32::from(up) << 31;
    (repeat | scan | extended | previous | transition) as isize
}

/// Posts one key press (with modifiers) as one message stream (modifier down, key down, key up,
/// modifier up); hosts that read `GetKeyState` still miss the modifier.
fn post_stroke(host: HWND, key: VirtualKey, stroke: &Stroke) -> Result<(), EscapeError> {
    let mut modifiers: Vec<VIRTUAL_KEY> = Vec::new();
    if stroke.ctrl {
        modifiers.push(VK_CONTROL);
    }
    if stroke.shift {
        modifiers.push(VK_SHIFT);
    }
    if stroke.alt {
        modifiers.push(VK_MENU);
    }
    for modifier in &modifiers {
        post(host, modifier_key(*modifier), false)?;
    }
    post(host, key, false)?;
    post(host, key, true)?;
    for modifier in modifiers.iter().rev() {
        post(host, modifier_key(*modifier), true)?;
    }
    Ok(())
}

fn modifier_key(key: VIRTUAL_KEY) -> VirtualKey {
    VirtualKey {
        code: key.0,
        scan: scan_code(key),
        extended: false,
    }
}

/// A scope that lends the keyboard to the host (RAII: always returned on drop).
struct FocusLoan {
    editor: HWND,
    /// The window that really had the focus (usually a WebView2 child), not the outer editor.
    saved: HWND,
}

/// Focuses `target` and verifies it. For another thread's window the input queues are attached only
/// around the call and the check: after detaching, `GetFocus` answers for this thread's queue.
unsafe fn set_focus_verified(target: HWND) -> bool {
    let current = GetCurrentThreadId();
    let target_thread = GetWindowThreadProcessId(target, None);
    if target_thread == 0 {
        return false;
    }
    let attached =
        target_thread != current && AttachThreadInput(current, target_thread, true).as_bool();
    let landed = {
        let _ = SetFocus(Some(target));
        let focused = GetFocus();
        !focused.0.is_null() && (focused == target || IsChild(target, focused).as_bool())
    };
    if attached {
        let _ = AttachThreadInput(current, target_thread, false);
    }
    landed
}

impl FocusLoan {
    fn take(editor: HWND, target: HWND) -> Option<Self> {
        // SAFETY: Win32 focus/thread queries and calls; handles come from this process's tree.
        unsafe {
            let saved = GetFocus();
            // Only a focus inside our own subtree can be lent: anything else could not be given
            // back.
            let own_focus = !saved.0.is_null()
                && IsWindow(Some(saved)).as_bool()
                && (saved == editor || IsChild(editor, saved).as_bool());
            if !own_focus {
                return None;
            }
            if !set_focus_verified(target) {
                return None;
            }
            Some(Self { editor, saved })
        }
    }
}

impl Drop for FocusLoan {
    fn drop(&mut self) {
        // SAFETY: as in `take`. Give the focus back to the exact child window, so WebView2 keeps
        // its DOM focus history. Only when that window is gone, fall back to the editor, whose
        // `WM_SETFOCUS` restores the page focus.
        unsafe {
            if set_focus_verified(self.saved) {
                return;
            }
            log::warn!(
                "[relay] focus restore failed: saved_hwnd={:#x} editor={:#x}; falling back to editor",
                self.saved.0 as usize,
                self.editor.0 as usize
            );
            if !set_focus_verified(self.editor) {
                log::warn!(
                    "[relay] focus restore failed again: editor={:#x} could not take focus",
                    self.editor.0 as usize
                );
            }
        }
    }
}

/// One `SendInput` keyboard event, filled with the VK.
fn key_input(key: VirtualKey, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if key.extended {
        flags.0 |= KEYEVENTF_EXTENDEDKEY.0;
    }
    if up {
        flags.0 |= KEYEVENTF_KEYUP.0;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(key.code),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Posts one key press with real input (`SendInput`) in one call so the host never sees half a
/// chord.
fn inject_stroke(
    editor: HWND,
    target: HWND,
    key: VirtualKey,
    stroke: &Stroke,
) -> Result<(), EscapeError> {
    let _loan = FocusLoan::take(editor, target).ok_or(EscapeError::PostFailed)?;
    let mut events: Vec<INPUT> = Vec::with_capacity(8);
    if stroke.ctrl {
        events.push(key_input(modifier_key(VK_CONTROL), false));
    }
    if stroke.shift {
        events.push(key_input(modifier_key(VK_SHIFT), false));
    }
    if stroke.alt {
        events.push(key_input(modifier_key(VK_MENU), false));
    }
    events.push(key_input(key, false));
    events.push(key_input(key, true));
    if stroke.alt {
        events.push(key_input(modifier_key(VK_MENU), true));
    }
    if stroke.shift {
        events.push(key_input(modifier_key(VK_SHIFT), true));
    }
    if stroke.ctrl {
        events.push(key_input(modifier_key(VK_CONTROL), true));
    }
    // SAFETY: the event array is a local `Vec`; the length and `cbSize` are exact.
    let sent = unsafe { SendInput(&events, std::mem::size_of::<INPUT>() as i32) };
    if sent != events.len() as u32 {
        return Err(EscapeError::PostFailed);
    }
    Ok(())
}

fn post(host: HWND, key: VirtualKey, up: bool) -> Result<(), EscapeError> {
    let message = if up { WM_KEYUP } else { WM_KEYDOWN };
    // SAFETY: in-process post, no blocking; the target was checked for visibility/foreground.
    unsafe {
        PostMessageW(
            Some(host),
            message,
            WPARAM(key.code as usize),
            LPARAM(key_lparam(key, up)),
        )
    }
    .map_err(|_| EscapeError::PostFailed)
}

#[cfg(test)]
mod tests;

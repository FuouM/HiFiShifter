use super::*;

fn code(name: &str) -> KeyCode {
    KeyCode::parse(name).expect(name)
}

fn bare(name: &str) -> Stroke {
    Stroke {
        code: code(name),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    }
}

/// Invariant: the recorded "previous host focus window" takes priority over the main window
/// (VEGAS logs showed the main window as target and still `no-response`).
/// Handle 0 and invalid handles must fall back to `RootOwner`, not go nowhere.
#[test]
fn a_missing_previous_focus_falls_back_to_the_root_owner() {
    let editor = HWND(std::ptr::null_mut());
    let host = HWND(std::ptr::dangling_mut::<core::ffi::c_void>());
    assert_eq!(
        keyboard_target(editor, host, None).unwrap().1,
        TargetKind::RootOwner
    );
    let stranger = HWND(std::ptr::without_provenance_mut(2));
    assert_eq!(
        keyboard_target(editor, host, Some(stranger)).unwrap().1,
        TargetKind::RootOwner,
        "认不出来的句柄必须被拒绝，而不是当成目标"
    );
}

/// Invariant: no injection when focus cannot be borrowed, and no state is left behind
/// (`FocusLoan` is RAII; the failure path must detach `AttachThreadInput` itself).
#[test]
fn a_focus_loan_is_refused_when_the_target_is_not_a_window() {
    let editor = HWND(std::ptr::null_mut());
    let target = HWND(std::ptr::without_provenance_mut(2));
    assert!(FocusLoan::take(editor, target).is_none());
}

/// Invariant: the lParam bit fields are right bit by bit (one wrong bit makes the host read
/// another key, shown only as "nothing happened").
#[test]
fn the_lparam_bitfields_match_the_win32_contract() {
    let space = VirtualKey {
        code: VK_SPACE.0,
        scan: 0x39,
        extended: false,
    };
    // Down: repeat 1, scan code 0x39, not extended, previous state 0, transition 0.
    assert_eq!(key_lparam(space, false), 0x0039_0001);
    // Up: previous state and transition both 1, so the top bit is 1; still must be unsigned.
    assert_eq!(key_lparam(space, true) as u32 as u64, 0xC039_0001);

    let left = VirtualKey {
        code: VK_LEFT.0,
        scan: 0x4B,
        extended: true,
    };
    assert_eq!(key_lparam(left, false), 0x014B_0001, "扩展键必须置 bit24");
    assert_eq!(key_lparam(left, true) as u32 as u64, 0xC14B_0001);
}

/// Invariant: every table entry has a virtual key code (guards "added to the table, forgot the
/// conversion").
#[test]
fn every_relayable_code_has_a_virtual_key() {
    for name in super::super::strokes::relayable_codes() {
        let parsed = KeyCode::parse(name).expect("表里的每一项都必须能解析");
        assert!(
            virtual_key(parsed).is_some(),
            "{name} 在键表里却没有虚拟键码"
        );
    }
}

/// Arrow and paging keys are extended, text keys are not; the host depends on this split.
#[test]
fn navigation_keys_are_extended_and_text_keys_are_not() {
    for name in ["Space", "Enter", "Tab", "Escape", "Backspace"] {
        assert!(!virtual_key(code(name)).unwrap().extended, "{name}");
    }
    for name in [
        "Insert",
        "Delete",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "ArrowLeft",
        "ArrowUp",
        "ArrowRight",
        "ArrowDown",
    ] {
        assert!(virtual_key(code(name)).unwrap().extended, "{name}");
    }
}

/// Function keys and numpad fall on two contiguous VK ranges.
#[test]
fn function_and_numpad_keys_land_on_the_vk_ranges() {
    assert_eq!(virtual_key(code("F1")).unwrap().code, 0x70);
    assert_eq!(virtual_key(code("F24")).unwrap().code, 0x87);
    assert_eq!(virtual_key(code("Numpad0")).unwrap().code, 0x60);
    assert_eq!(virtual_key(code("Numpad9")).unwrap().code, 0x69);
    // Numpad Enter shares the VK with main Enter; only the extended bit tells them apart.
    assert_eq!(virtual_key(code("NumpadEnter")).unwrap().code, VK_RETURN.0);
    assert!(virtual_key(code("NumpadEnter")).unwrap().extended);
    assert!(!virtual_key(code("Enter")).unwrap().extended);
}

/// A rejection before posting must give a structured reason, not panic or stay silent.
#[test]
fn a_dead_window_is_refused_rather_than_posted_to() {
    // Handle 0 is not a window: a clear reason, no post, no panic.
    let mut escape = WindowsEscape;
    assert_eq!(
        escape.escape(0, None, &bare("Space"), false),
        Err(EscapeError::NoHostWindow)
    );
}

/// Invariant: without a host window, handing back fails instead of pretending (`Ok` would tell
/// the user "handed back" while focus stays in the plugin).
#[test]
fn an_empty_window_handle_is_refused_instead_of_reported_as_handed_back() {
    let mut escape = WindowsEscape;
    assert_eq!(escape.focus_host(0, None), Err(EscapeError::NoHostWindow));
}

/// A destroyed "previous focus window" must never be taken as a target.
#[test]
fn a_dead_previous_focus_target_is_never_used() {
    let dead = HWND(std::ptr::null_mut());
    let editor = HWND(std::ptr::null_mut());
    let host = HWND(std::ptr::null_mut());
    assert!(!focus_target_belongs_to(dead, editor, host));
}

/// Invariant: the foreground criterion is window tree membership, not equality with the main
/// window (the old equality check never posted in the floating form).
#[test]
fn a_foreground_window_is_accepted_by_tree_membership_not_by_equality() {
    // Handle 0 is always rejected (no foreground window / no host).
    let host = HWND(std::ptr::dangling_mut::<core::ffi::c_void>());
    assert!(!belongs_to_host_tree(HWND::default(), host, host));
    assert!(!belongs_to_host_tree(host, host, HWND::default()));
    // Non-window handle: all four queries fail or return null => must reject, not pass by luck.
    let stranger = HWND(std::ptr::without_provenance_mut(2));
    assert!(
        !belongs_to_host_tree(stranger, host, host),
        "不认识的前台窗口必须被拒绝"
    );
}

/// Invariant: modified chords may be sent out (via injection), `Meta` may not (it has system
/// side effects and could open the Start menu).
#[test]
fn a_modified_stroke_is_relayed_but_meta_is_refused() {
    let mut escape = WindowsEscape;
    let mut stroke = bare("Space");
    stroke.ctrl = true;
    // Handle 0 is not a window => "host window not found", not "key unsupported".
    assert_eq!(
        escape.escape(0, None, &stroke, false),
        Err(EscapeError::NoHostWindow)
    );
    stroke.meta = true;
    assert_eq!(
        escape.escape(0, None, &stroke, false),
        Err(EscapeError::UnsupportedKey)
    );
}

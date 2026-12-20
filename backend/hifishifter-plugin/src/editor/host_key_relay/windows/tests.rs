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

/// **不变量：记下来的"上一个宿主焦点窗口"优先于主窗口。**
///
/// 【为什么钉死】VEGAS 的日志证明目标**已经是**主窗口（`class=Vegas.Class.Frame`）
/// 却仍然 `no-response` —— 说明"投给谁"还有一层没用上：用户按键之前正在用的那个
/// 宿主窗口。这个句柄本来就记着（`WM_KILLFOCUS` 的 wParam），此前没有投递路径用过。
///
/// 句柄 0 与非法句柄必须落回 `RootOwner`，而不是"投进虚空"。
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

/// **不变量：租不到焦点就不注入，而且不留下任何状态。**
///
/// 【为什么钉死】`FocusLoan` 是 RAII：失败路径必须自己把 `AttachThreadInput` 解掉。
/// 这里用非法句柄走一遍失败分支 —— 它同时证明"拿不到焦点时返回 None"这条契约。
#[test]
fn a_focus_loan_is_refused_when_the_target_is_not_a_window() {
    let editor = HWND(std::ptr::null_mut());
    let target = HWND(std::ptr::without_provenance_mut(2));
    assert!(FocusLoan::take(editor, target).is_none());
}

/// **不变量：lParam 的位域逐位正确。**
///
/// 【为什么钉死】宿主用 lParam 判断"这是不是抬起""是不是扩展键"。位域错一位，
/// 宿主会把它当成另一个键 —— 而表现只是"按了没反应"，最难查的一类。
#[test]
fn the_lparam_bitfields_match_the_win32_contract() {
    let space = VirtualKey {
        code: VK_SPACE.0,
        scan: 0x39,
        extended: false,
    };
    // 按下：重复 1、扫描码 0x39、非扩展、前一状态 0、转换状态 0。
    assert_eq!(key_lparam(space, false), 0x0039_0001);
    // 抬起：前一状态与转换状态都置 1，最高位因此为 1 —— 必须仍是**无符号**拼法。
    assert_eq!(key_lparam(space, true) as u32 as u64, 0xC039_0001);

    let left = VirtualKey {
        code: VK_LEFT.0,
        scan: 0x4B,
        extended: true,
    };
    assert_eq!(key_lparam(left, false), 0x014B_0001, "扩展键必须置 bit24");
    assert_eq!(key_lparam(left, true) as u32 as u64, 0xC14B_0001);
}

/// **不变量：键表里每一项都有虚拟键码。**
///
/// 【为什么是回归测试】表与换算各写一份时，最容易发生的漂移是"表里加了、换算忘了"，
/// 表现是那个键按了毫无反应、且没有任何提示。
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

/// 方向键/翻页键是扩展键，文本类不是 —— 宿主编排逻辑依赖这个分类。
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

/// 功能键与小键盘落在 VK 的两个连续区间上。
#[test]
fn function_and_numpad_keys_land_on_the_vk_ranges() {
    assert_eq!(virtual_key(code("F1")).unwrap().code, 0x70);
    assert_eq!(virtual_key(code("F24")).unwrap().code, 0x87);
    assert_eq!(virtual_key(code("Numpad0")).unwrap().code, 0x60);
    assert_eq!(virtual_key(code("Numpad9")).unwrap().code, 0x69);
    // 小键盘回车与主键盘回车同码，只有扩展位能区分。
    assert_eq!(virtual_key(code("NumpadEnter")).unwrap().code, VK_RETURN.0);
    assert!(virtual_key(code("NumpadEnter")).unwrap().extended);
    assert!(!virtual_key(code("Enter")).unwrap().extended);
}

/// 投递前的拒绝必须给出**结构化**原因，而不是 panic 或静默。
#[test]
fn a_dead_window_is_refused_rather_than_posted_to() {
    // 0 号句柄不是窗口：必须得到明确原因，不能投递、不能 panic。
    let mut escape = WindowsEscape;
    assert_eq!(
        escape.escape(0, None, &bare("Space"), false),
        Err(EscapeError::NoHostWindow)
    );
}

/// **不变量：拿不到宿主窗口时，交还必须失败而不是假装成功。**
///
/// 【为什么钉死】"把键盘交给宿主"唯一的失败形态就是**什么都没发生**。若这里
/// 返回 `Ok`，调用方会告诉用户"已交还"，而焦点其实还在插件里。
#[test]
fn an_empty_window_handle_is_refused_instead_of_reported_as_handed_back() {
    let mut escape = WindowsEscape;
    assert_eq!(escape.focus_host(0, None), Err(EscapeError::NoHostWindow));
}

/// 记下来的"上一个焦点窗口"若已销毁，绝不能被当成目标。
#[test]
fn a_dead_previous_focus_target_is_never_used() {
    let dead = HWND(std::ptr::null_mut());
    let editor = HWND(std::ptr::null_mut());
    let host = HWND(std::ptr::null_mut());
    assert!(!focus_target_belongs_to(dead, editor, host));
}

/// **不变量：前台判据看的是"窗口树归属"，不是"等于主窗口"。**
///
/// 【为什么这是本轮的关键回归】插件通常活在自己的顶层窗口里（宿主的 FX 链 /
/// 插件浮窗），那个窗口才是前台；而投递目标是它的 **root owner**（宿主主窗口）。
/// 两者恒不相等 —— 旧判据因此在浮窗形态下**一次都没投递过**，而那正是"让路按了
/// 没反应"的直接原因。
#[test]
fn a_foreground_window_is_accepted_by_tree_membership_not_by_equality() {
    // 句柄 0 一律拒绝（没有前台窗口 / 没有宿主）。
    let host = HWND(std::ptr::dangling_mut::<core::ffi::c_void>());
    assert!(!belongs_to_host_tree(HWND::default(), host, host));
    assert!(!belongs_to_host_tree(host, host, HWND::default()));
    // 非窗口句柄：四个查询都会失败或返回 null ⇒ 必须拒绝，而不是"碰巧通过"。
    let stranger = HWND(std::ptr::without_provenance_mut(2));
    assert!(
        !belongs_to_host_tree(stranger, host, host),
        "不认识的前台窗口必须被拒绝"
    );
}

/// **不变量：带修饰的组合允许外送（走注入），`Meta` 不允许。**
///
/// 【为什么与上一轮不同】合成消息确实不能忠实转交组合键（不更新异步键状态），
/// 但注入可以 —— 所以"带修饰"不再是**拒绝**的理由，而是"必须走注入"的理由
/// （见 `escape` 里的两条路）。`Meta`（Win 键）仍然拒绝：它带系统级副作用，
/// 外送一次就可能把开始菜单弹出来。
#[test]
fn a_modified_stroke_is_relayed_but_meta_is_refused() {
    let mut escape = WindowsEscape;
    let mut stroke = bare("Space");
    stroke.ctrl = true;
    // 句柄 0 不是窗口 ⇒ 走到「找不到宿主窗口」，而不是「这个键不支持」。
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

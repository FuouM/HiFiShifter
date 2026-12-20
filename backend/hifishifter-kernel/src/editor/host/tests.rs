use super::*;

/// ARA-only 后端的能力契约：能看/能听/能渲染/能调参，但**写不进去**。
///
/// 【为什么钉死】这是"非 REAPER 宿主上编辑只读"这条用户可见承诺的唯一出处。
/// 一旦有人把某个写能力位改成 true，界面就会给出一个必然失败的入口。
#[test]
fn ara_only_reports_read_only_geometry_but_keeps_observation() {
    let caps = HostCapabilities::ara_only();
    assert!(caps.transport, "播放光标在任意 ARA 宿主上都要走");
    assert!(caps.clip_geometry, "ARA 直接给出 region 几何");
    assert!(!caps.clip_write, "ARA 2.0 不允许插件改 region 几何");
    assert!(!caps.split);
    assert!(!caps.undo_stack, "本地栈承载撤销");
    assert!(!caps.media_import);
    assert!(!caps.track_create);
    assert!(!caps.item_clipboard);
    assert!(!caps.fade_axes);
    // 【为什么 ARA-only 上一定是 false】倒放写回要 `SetItemStateChunk`，而
    // ARA 2.0 连 region 几何都不允许插件改 —— 结构写回更不可能。
    assert!(!caps.clip_reverse);
    assert!(!caps.take_pitch_bridge);
    assert!(!HostKind::AraOnly.clip_write_allowed());
    assert!(HostKind::Reaper.clip_write_allowed());
}

/// 未绑定后端时是"全否"，不是"全有"。
#[test]
fn unbound_capabilities_are_all_false() {
    let caps = HostCapabilities::none();
    assert_eq!(caps, HostCapabilities::default());
    assert!(!caps.transport && !caps.clip_geometry && !caps.clip_write);
}

/// 能力位序列化成前端认得的 camelCase。
#[test]
fn capabilities_serialize_in_camel_case() {
    let json = serde_json::to_value(HostCapabilities::ara_only()).unwrap();
    assert_eq!(json["clipWrite"], false);
    assert_eq!(json["clipGeometry"], true);
    assert_eq!(json["undoStack"], false);
    // 两位新能力必须原样出现在快照里：前端按 camelCase 读它们，
    // 名字写错就是"菜单永远不出现"，而不会有任何编译错误。
    assert_eq!(json["clipReverse"], false);
    assert_eq!(json["takePitchBridge"], false);
}

/// 身份序列化成 snake_case 字符串。
#[test]
fn host_kind_serializes_as_a_stable_token() {
    assert_eq!(
        serde_json::to_value(HostKind::AraOnly).unwrap(),
        serde_json::json!("ara_only")
    );
    assert_eq!(HostKind::Reaper.as_str(), "reaper");
    assert_eq!(
        serde_json::to_value(HostKind::Capture).unwrap(),
        serde_json::json!("capture")
    );
    assert_eq!(HostKind::Capture.as_str(), "capture");
}

/// Capture 后端的能力契约：**能录、能听、能导出，但没有任何宿主片段几何**。
///
/// 【为什么钉死 `clip_geometry == false`】这是 Capture 与 ARA-only 最本质的差别，
/// 也是最容易顺手写错的一位（照抄 `ara_only()` 就会写成 true）。写成 true 的后果
/// 不是崩溃，而是前端去读一份**从来不存在**的宿主几何：时间线空着，却没有任何
/// 解释。这条断言把那个错误变成编译期/测试期可见。
#[test]
fn capture_backend_captures_audio_but_owns_no_host_geometry() {
    let caps = HostCapabilities::capture_backend();
    assert!(caps.capture, "这一位就是本后端存在的理由");
    assert!(
        caps.transport,
        "ProcessContext 的工程时间是录制对齐的前提，不是可选装饰"
    );
    assert!(
        !caps.clip_geometry,
        "Capture 宿主一个片段都不给 —— 片段是我们按录制连续性切出来的"
    );
    assert!(!caps.clip_write);
    assert!(!caps.split);
    assert!(!caps.undo_stack, "本地栈承载撤销");
    assert!(!caps.media_import);
    assert!(!caps.track_create);
    assert!(!caps.item_clipboard);
    assert!(!caps.fade_axes);
    assert!(caps.export_audio, "导出只渲染自己的 PCM，不碰宿主接口");
    assert!(caps.export_data);
    assert!(!HostKind::Capture.clip_write_allowed());
}

/// `capture` 这一位只在 Capture 后端上为真 —— 它不能靠"是不是别的后端"推出来。
#[test]
fn only_the_capture_backend_claims_the_capture_capability() {
    assert!(!HostCapabilities::none().capture);
    assert!(!HostCapabilities::ara_only().capture);
    assert!(HostCapabilities::capture_backend().capture);
}

use super::*;

/// ARA-only capability contract: observe and tune, but no writes. Sole pin of the
/// "read-only on non-REAPER hosts" promise.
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
    // Reverse write-back needs `SetItemStateChunk`; ARA 2.0 forbids even region geometry edits.
    assert!(!caps.clip_reverse);
    assert!(!caps.take_pitch_bridge);
    assert!(!HostKind::AraOnly.clip_write_allowed());
    assert!(HostKind::Reaper.clip_write_allowed());
}

/// An unbound backend supports nothing.
#[test]
fn unbound_capabilities_are_all_false() {
    let caps = HostCapabilities::none();
    assert_eq!(caps, HostCapabilities::default());
    assert!(!caps.transport && !caps.clip_geometry && !caps.clip_write);
}

/// Capabilities serialize as the camelCase names the frontend reads.
#[test]
fn capabilities_serialize_in_camel_case() {
    let json = serde_json::to_value(HostCapabilities::ara_only()).unwrap();
    assert_eq!(json["clipWrite"], false);
    assert_eq!(json["clipGeometry"], true);
    assert_eq!(json["undoStack"], false);
    // A misspelled name here means a menu that never appears, with no compile error.
    assert_eq!(json["clipReverse"], false);
    assert_eq!(json["takePitchBridge"], false);
}

/// Identity serializes as a snake_case string.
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

/// Capture capability contract: records, plays and exports, but owns no host clip geometry.
/// `clip_geometry == false` is the easy-to-get-wrong bit (copying `ara_only()` gives true).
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

/// `capture` is true only on the Capture backend.
#[test]
fn only_the_capture_backend_claims_the_capture_capability() {
    assert!(!HostCapabilities::none().capture);
    assert!(!HostCapabilities::ara_only().capture);
    assert!(HostCapabilities::capture_backend().capture);
}

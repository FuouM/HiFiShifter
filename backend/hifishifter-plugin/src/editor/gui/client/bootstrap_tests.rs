use super::BootstrapFlags;

/// **不变量：每个格式的 bootstrap 都带同一份 ARA 发现读数。**
///
/// 【为什么钉死】"宿主有没有把本插件当 ARA 插件"决定页面怎么解释"没有片段"：
/// 是宿主不支持 ARA，还是 ARA 已握手但时间线为空。这个读数曾经只由 CLAP 外壳
/// 自己拼进 bootstrap，VST3 的页面根本读不到；现在它来自共享诊断层的同一个原子量。
#[test]
fn every_bootstrap_carries_the_shared_ara_discovery_readout() {
    let boot = super::bootstrap_capabilities(None, "view-1");
    assert!(boot["araDiscovery"]["factoryQueriedByHost"].is_boolean());
    assert!(boot["araDiscovery"]["araActive"].is_boolean());
    assert_eq!(
        boot["araDiscovery"]["format"],
        serde_json::json!(crate::log_tag())
    );
}

/// `trackGrouping` 不随任何宿主能力变化 —— 它守卫的是纯插件的参数分组。
///
/// 【回归】它此前被写成复用 `audioImport`，于是宿主缺少媒体 API 时，插件里
/// 本不需要任何宿主写能力的轨道拖动会无声失效。
#[test]
fn track_grouping_does_not_depend_on_host_media_apis() {
    for media_import in [true, false] {
        let flags = BootstrapFlags {
            capture_caps: None,
            transport_control: false,
            fade_axes: None,
            history_backend: "local",
            host_kind: "ara_only",
            host_capabilities: hifishifter_kernel::editor::host::HostCapabilities {
                media_import,
                ..hifishifter_kernel::editor::host::HostCapabilities::ara_only()
            },
        };
        assert_eq!(
            flags.to_json("view-7")["trackGrouping"],
            serde_json::json!(true),
            "mediaImport={media_import} 时 trackGrouping 被错误地关掉了"
        );
    }
}

/// 宿主能力标志必须**原样**透传：前端按它们决定开放哪些操作。
#[test]
fn host_capabilities_pass_through_unchanged() {
    let flags = BootstrapFlags {
        capture_caps: None,
        transport_control: true,
        fade_axes: Some("legacy"),
        history_backend: "local",
        host_kind: "ara_only",
        host_capabilities: hifishifter_kernel::editor::host::HostCapabilities {
            split: true,
            media_import: true,
            track_create: true,
            ..hifishifter_kernel::editor::host::HostCapabilities::ara_only()
        },
    };
    let json = flags.to_json("view-42");
    assert_eq!(json["version"], serde_json::json!(1));
    assert_eq!(json["viewId"], serde_json::json!("view-42"));
    assert_eq!(json["transportControl"], serde_json::json!(true));
    assert_eq!(json["fadeAxes"], serde_json::json!("legacy"));
    // 后端身份与能力位必须原样透传：前端据此显示只读横幅。
    assert_eq!(json["hostKind"], serde_json::json!("ara_only"));
    assert_eq!(
        json["hostCapabilities"]["clipWrite"],
        serde_json::json!(false)
    );
    assert_eq!(
        json["hostCapabilities"]["clipGeometry"],
        serde_json::json!(true)
    );
    assert_eq!(json["hostCapabilities"]["split"], serde_json::json!(true));
    assert_eq!(
        json["hostCapabilities"]["mediaImport"],
        serde_json::json!(true)
    );
    assert_eq!(
        json["hostCapabilities"]["trackCreate"],
        serde_json::json!(true)
    );
}

/// 写能力只有**一个**来源：顶层不得再出现 `clipEditing` / `audioImport` 这类副本。
///
/// 【回归】两处并存时（一处按本实例原生扩展、一处按 `project_history_host()`）
/// 必然漂移，而"哪一份算数"没人说得清。
#[test]
fn host_write_capabilities_have_a_single_source() {
    let flags = BootstrapFlags {
        capture_caps: None,
        transport_control: false,
        fade_axes: None,
        history_backend: "local",
        host_kind: "ara_only",
        host_capabilities: hifishifter_kernel::editor::host::HostCapabilities::ara_only(),
    };
    let json = flags.to_json("v");
    for stale in [
        "clipEditing",
        "clipSplitting",
        "clipClipboard",
        "audioImport",
        "trackCreation",
    ] {
        assert!(
            json.get(stale).is_none(),
            "顶层不应再出现 `{stale}`：写能力只由 `hostCapabilities` 提供"
        );
    }
}

/// `trackCreate` 与 `mediaImport` 是独立能力：导入音频蕴含建轨，建轨不蕴含导入。
///
/// 【为什么单独钉住】合成一个标志会让"添加轨道"随"能不能导入音频"一起开关 ——
/// 而这两件事的门槛不同（建轨还需要 `InsertTrackInProject` / FX 接口）。
#[test]
fn track_creation_is_independent_of_audio_import() {
    let flags = BootstrapFlags {
        capture_caps: None,
        transport_control: false,
        fade_axes: None,
        history_backend: "local",
        host_kind: "ara_only",
        host_capabilities: hifishifter_kernel::editor::host::HostCapabilities {
            media_import: false,
            track_create: true,
            ..hifishifter_kernel::editor::host::HostCapabilities::ara_only()
        },
    };
    let json = flags.to_json("v");
    assert_eq!(
        json["hostCapabilities"]["mediaImport"],
        serde_json::json!(false)
    );
    assert_eq!(
        json["hostCapabilities"]["trackCreate"],
        serde_json::json!(true)
    );
}

/// 未知轴语义必须如实报 `null`，前端据此保持只读（不猜）。
#[test]
fn an_unknown_fade_axis_set_is_reported_as_null() {
    let flags = BootstrapFlags {
        capture_caps: None,
        transport_control: false,
        fade_axes: None,
        history_backend: "local",
        host_kind: "ara_only",
        host_capabilities: hifishifter_kernel::editor::host::HostCapabilities::ara_only(),
    };
    assert_eq!(flags.to_json("v")["fadeAxes"], serde_json::Value::Null);
}

/// 新轴宿主如实报 `continuous`：前端据此只给连续滑杆、不摆预设按钮。
#[test]
fn a_continuous_fade_axis_host_is_reported_as_such() {
    let flags = BootstrapFlags {
        capture_caps: None,
        transport_control: false,
        fade_axes: Some("continuous"),
        history_backend: "local",
        host_kind: "ara_only",
        host_capabilities: hifishifter_kernel::editor::host::HostCapabilities::ara_only(),
    };
    assert_eq!(
        flags.to_json("v")["fadeAxes"],
        serde_json::json!("continuous")
    );
}

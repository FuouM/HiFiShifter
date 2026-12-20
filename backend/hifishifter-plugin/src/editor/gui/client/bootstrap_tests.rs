use super::BootstrapFlags;

/// Invariant: every format's bootstrap carries the same ARA discovery readout. The page uses
/// it to tell "host lacks ARA" from "ARA handshaken but timeline empty"; it comes from one
/// shared diagnostics atomic (formerly only the CLAP shell added it).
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

/// `trackGrouping` does not vary with host capabilities (it guards plugin-only parameter
/// grouping). Regression: it once reused `audioImport`, silently disabling track dragging
/// on hosts without media APIs.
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

/// Host capability flags pass through unchanged; the frontend gates operations on them.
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
    // Backend identity and capability bits pass through unchanged (drives the read-only banner).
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

/// Write capability has a single source: no top-level `clipEditing` / `audioImport` copies
/// (two coexisting sources drift and nobody can say which counts).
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

/// `trackCreate` and `mediaImport` are independent: importing audio implies creating a
/// track, not the reverse (track creation also needs `InsertTrackInProject` / FX interfaces).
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

/// Unknown axis semantics are reported as `null`; the frontend stays read-only (no guessing).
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

/// A new-axis host reports `continuous`: the frontend shows only a continuous slider.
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

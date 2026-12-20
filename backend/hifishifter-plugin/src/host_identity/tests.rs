use super::*;

fn evidence(source: EvidenceSource, name: &str) -> Evidence {
    Evidence {
        source,
        name: name.to_string(),
    }
}

/// REAPER 自报其名：直接命中。
#[test]
fn reaper_is_recognised_from_the_vst3_name() {
    let identity = resolve_identity(&[evidence(EvidenceSource::Vst3Name, "reaper")]);
    assert_eq!(identity.display, "REAPER");
    assert_eq!(identity.source, Some(EvidenceSource::Vst3Name));
}

/// VEGAS 的 VST 宿主壳：包装器名不该被当成宿主，祖先才是。
#[test]
fn vegas_is_recognised_from_the_wrapper_and_its_ancestor_chain() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::ProcessImage, "sfvstwrap.exe"),
        evidence(EvidenceSource::Vst3Name, "sfvstwrap"),
        evidence(EvidenceSource::Ancestor, "vegas180.exe"),
        evidence(EvidenceSource::Ancestor, "explorer.exe"),
    ]);
    assert_eq!(identity.display, "VEGAS Pro");
    assert_eq!(identity.source, Some(EvidenceSource::Ancestor));
    assert_eq!(identity.via, None);
}

/// 只有包装器、没有祖先时仍然报出宿主，并注明经由谁。
#[test]
fn a_wrapper_alone_still_names_the_daw_and_says_how() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::ProcessImage, "fruity-wrapper.exe"),
        evidence(EvidenceSource::Vst3Name, "fruity-wrapper"),
    ]);
    assert_eq!(identity.display, "FL Studio (via fruity-wrapper)");
    assert_eq!(identity.via.as_deref(), Some("fruity-wrapper"));
}

/// 扫描服务器是家族共用组件，名字里没有产品信息：只能报到家族。
#[test]
fn the_scan_server_only_proves_the_family() {
    let identity = resolve_identity(&[evidence(
        EvidenceSource::Vst3Name,
        "audio_plugin_scan_server_vst3_x64",
    )]);
    assert_eq!(identity.display, "VEGAS Creative Software");
    assert_eq!(identity.via, None);
}

/// `sfvstwrap` 是 VEGAS Creative Software **全家**共用的壳：单独出现时只能证明家族，
/// **推不出** VEGAS Pro（ACID Pro / Sound Forge / Movie Studio 用的是同一个壳）。
#[test]
fn the_vegas_wrapper_alone_only_proves_the_family() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::ProcessImage, "sfvstwrap.exe"),
        evidence(EvidenceSource::Vst3Name, "sfvstwrap"),
    ]);
    assert_eq!(identity.display, "VEGAS Creative Software (via sfvstwrap)");
    assert_eq!(identity.via.as_deref(), Some("sfvstwrap"));
    assert!(
        !identity.display.contains("VEGAS Pro"),
        "包装器名里没有产品信息，不能猜成 VEGAS Pro"
    );
}

/// 同一个壳后面的兄弟产品：祖先链认出来就报它，而不是 VEGAS Pro。
#[test]
fn a_sibling_product_in_the_family_is_named_instead_of_vegas_pro() {
    for (exe, expected) in [
        ("vegas180.exe", "VEGAS Pro"),
        ("acidpro.exe", "ACID Pro"),
        ("soundforge.exe", "Sound Forge"),
        ("movie_studio_17.exe", "Movie Studio"),
    ] {
        let identity = resolve_identity(&[
            evidence(EvidenceSource::ProcessImage, "sfvstwrap.exe"),
            evidence(EvidenceSource::Ancestor, exe),
        ]);
        assert_eq!(identity.display, expected, "{exe}");
        assert_eq!(identity.source, Some(EvidenceSource::Ancestor), "{exe}");
        assert_eq!(identity.via, None, "{exe}");
    }
}

/// 祖先认不出来时如实报家族 —— 这正是此前会错报 VEGAS Pro 的那个形状。
#[test]
fn an_unrecognised_ancestor_behind_the_wrapper_does_not_become_vegas_pro() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::ProcessImage, "sfvstwrap.exe"),
        evidence(EvidenceSource::Ancestor, "some-unknown-daw.exe"),
    ]);
    assert_eq!(identity.display, "VEGAS Creative Software (via sfvstwrap)");
    assert!(identity
        .describe()
        .contains("process-ancestor:some-unknown-daw.exe"));
}

/// Cubase 加载期只给 unknown：此时**不能**编一个名字出来。
#[test]
fn an_unknown_vst3_name_is_not_evidence() {
    let identity = resolve_identity(&[evidence(EvidenceSource::Vst3Name, "unknown")]);
    assert_eq!(identity.display, "unknown");
    assert_eq!(identity.source, None);
}

/// 未收录的宿主保留全部证据 —— 下次加别名就靠它。
#[test]
fn an_unlisted_host_keeps_every_piece_of_evidence() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::ProcessImage, "sfvstwrap.exe"),
        evidence(EvidenceSource::Ancestor, "some-unknown-daw.exe"),
    ]);
    assert_eq!(identity.evidence.len(), 2);
    assert!(identity
        .describe()
        .contains("process-ancestor:some-unknown-daw.exe"));
}

/// 环境变量覆盖压过一切（未收录宿主的逃生门）。
#[test]
fn the_env_override_wins_over_everything() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::EnvOverride, "My DAW"),
        evidence(EvidenceSource::Vst3Name, "reaper"),
        evidence(EvidenceSource::Ancestor, "vegas180.exe"),
    ]);
    assert_eq!(identity.display, "My DAW");
    assert_eq!(identity.source, Some(EvidenceSource::EnvOverride));
}

/// ARA 名比进程证据更可信：它不经过包装器。
#[test]
fn the_ara_name_outranks_process_evidence() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::AraName, "Nuendo"),
        evidence(EvidenceSource::Ancestor, "vegas180.exe"),
    ]);
    assert_eq!(identity.display, "Nuendo");
    assert_eq!(identity.source, Some(EvidenceSource::AraName));
}

/// 大小写与扩展名不影响命中。
#[test]
fn names_are_normalised_before_matching() {
    assert_eq!(lookup("REAPER.exe"), Some("REAPER"));
    assert_eq!(lookup("C:/Program Files/REAPER/reaper.exe"), Some("REAPER"));
    assert_eq!(lookup("Cubase15.exe"), Some("Cubase"));
    // 家族共用的壳与扫描器**不是**产品名，别名表必须查不到它们。
    assert_eq!(lookup("sfvstwrap.exe"), None);
    assert_eq!(lookup("audio_plugin_scan_server_vst3_x64"), None);
    assert_eq!(family_of("sfvstwrap.exe"), Some("VEGAS Creative Software"));
    assert_eq!(
        family_of("audio_plugin_scan_server_vst3_x64"),
        Some("VEGAS Creative Software")
    );
    assert_eq!(family_of("fruity-wrapper"), None);
}

/// VEGAS 家族宿主隐藏 ARA 入口点（家族桥拒绝 ARA 标记的模块，ACID Pro 11 实测）。
#[test]
fn the_vegas_family_hides_ara_entry_points() {
    assert!(ara_entry_points_hidden(true, None, None));
}

/// 其它宿主保持 ARA 暴露（REAPER / Cubase / Studio One 不受影响）。
#[test]
fn other_hosts_still_expose_ara_entry_points() {
    assert!(!ara_entry_points_hidden(false, None, None));
}

/// `HIFISHIFTER_NO_ARA=1` 是全局杀开关：压过家族闸门，也压过 FORCE_ARA。
#[test]
fn no_ara_wins_over_everything() {
    assert!(ara_entry_points_hidden(false, Some("1"), None));
    assert!(ara_entry_points_hidden(true, Some("1"), None));
    assert!(ara_entry_points_hidden(true, Some("1"), Some("1")));
    // 值要 trim 后等于 "1"：首尾空白不影响判定，其它值一律视为未设置。
    assert!(ara_entry_points_hidden(true, Some(" 1 "), None));
    assert!(ara_entry_points_hidden(false, Some(" 1 "), Some("0")));
    assert!(!ara_entry_points_hidden(true, Some("on"), Some("1")));
}

/// `HIFISHIFTER_FORCE_ARA=1` 只覆盖家族闸门，给修好的宿主版本与现场排查留门。
#[test]
fn force_ara_only_overrides_the_family_gate() {
    assert!(!ara_entry_points_hidden(true, None, Some("1")));
    assert!(!ara_entry_points_hidden(false, None, Some("1")));
    assert!(!ara_entry_points_hidden(true, Some("0"), Some("1")));
}

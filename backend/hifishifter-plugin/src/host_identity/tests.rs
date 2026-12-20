use super::*;

fn evidence(source: EvidenceSource, name: &str) -> Evidence {
    Evidence {
        source,
        name: name.to_string(),
    }
}

/// REAPER reports its own name: direct hit.
#[test]
fn reaper_is_recognised_from_the_vst3_name() {
    let identity = resolve_identity(&[evidence(EvidenceSource::Vst3Name, "reaper")]);
    assert_eq!(identity.display, "REAPER");
    assert_eq!(identity.source, Some(EvidenceSource::Vst3Name));
}

/// VEGAS's VST host shell: the wrapper name must not be taken as the host, the ancestor is.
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

/// With a wrapper and no ancestor the host is still reported, noting via whom.
#[test]
fn a_wrapper_alone_still_names_the_daw_and_says_how() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::ProcessImage, "fruity-wrapper.exe"),
        evidence(EvidenceSource::Vst3Name, "fruity-wrapper"),
    ]);
    assert_eq!(identity.display, "FL Studio (via fruity-wrapper)");
    assert_eq!(identity.via.as_deref(), Some("fruity-wrapper"));
}

/// The scan server is a family-shared component with no product in its name: family only.
#[test]
fn the_scan_server_only_proves_the_family() {
    let identity = resolve_identity(&[evidence(
        EvidenceSource::Vst3Name,
        "audio_plugin_scan_server_vst3_x64",
    )]);
    assert_eq!(identity.display, "VEGAS Creative Software");
    assert_eq!(identity.via, None);
}

/// `sfvstwrap` is shared by the **whole** VEGAS Creative Software family: alone it proves only
/// the family and **cannot imply** VEGAS Pro (ACID Pro / Sound Forge / Movie Studio use it too).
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

/// Sibling products behind the same shell: report what the ancestor chain recognises, not
/// VEGAS Pro.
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

/// When no ancestor is recognised, report the family as it is (the shape that used to be
/// misreported as VEGAS Pro).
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

/// Cubase only gives unknown while loading: a name must **not** be invented.
#[test]
fn an_unknown_vst3_name_is_not_evidence() {
    let identity = resolve_identity(&[evidence(EvidenceSource::Vst3Name, "unknown")]);
    assert_eq!(identity.display, "unknown");
    assert_eq!(identity.source, None);
}

/// An unlisted host keeps all its evidence; the next alias is added from it.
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

/// The environment override beats everything (escape hatch for unlisted hosts).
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

/// The ARA name is more trusted than process evidence: it does not pass through a wrapper.
#[test]
fn the_ara_name_outranks_process_evidence() {
    let identity = resolve_identity(&[
        evidence(EvidenceSource::AraName, "Nuendo"),
        evidence(EvidenceSource::Ancestor, "vegas180.exe"),
    ]);
    assert_eq!(identity.display, "Nuendo");
    assert_eq!(identity.source, Some(EvidenceSource::AraName));
}

/// Case and extension do not affect a hit.
#[test]
fn names_are_normalised_before_matching() {
    assert_eq!(lookup("REAPER.exe"), Some("REAPER"));
    assert_eq!(lookup("C:/Program Files/REAPER/reaper.exe"), Some("REAPER"));
    assert_eq!(lookup("Cubase15.exe"), Some("Cubase"));
    // The family's shared shell and scanner are not product names.
    assert_eq!(lookup("sfvstwrap.exe"), None);
    assert_eq!(lookup("audio_plugin_scan_server_vst3_x64"), None);
    assert_eq!(family_of("sfvstwrap.exe"), Some("VEGAS Creative Software"));
    assert_eq!(
        family_of("audio_plugin_scan_server_vst3_x64"),
        Some("VEGAS Creative Software")
    );
    assert_eq!(family_of("fruity-wrapper"), None);
}

/// VEGAS family hosts hide the ARA entry points (the family bridge refuses ARA-marked modules,
/// measured in ACID Pro 11).
#[test]
fn the_vegas_family_hides_ara_entry_points() {
    assert!(ara_entry_points_hidden(true, None, None));
}

/// Other hosts keep ARA exposed (REAPER / Cubase / Studio One are unaffected).
#[test]
fn other_hosts_still_expose_ara_entry_points() {
    assert!(!ara_entry_points_hidden(false, None, None));
}

/// `HIFISHIFTER_NO_ARA=1` is a global kill switch: it beats the family gate and FORCE_ARA.
#[test]
fn no_ara_wins_over_everything() {
    assert!(ara_entry_points_hidden(false, Some("1"), None));
    assert!(ara_entry_points_hidden(true, Some("1"), None));
    assert!(ara_entry_points_hidden(true, Some("1"), Some("1")));
    // The value must equal "1" after trimming; surrounding whitespace is ignored, any other
    // value counts as unset.
    assert!(ara_entry_points_hidden(true, Some(" 1 "), None));
    assert!(ara_entry_points_hidden(false, Some(" 1 "), Some("0")));
    assert!(!ara_entry_points_hidden(true, Some("on"), Some("1")));
}

/// `HIFISHIFTER_FORCE_ARA=1` only overrides the family gate (door for fixed host versions and
/// field debugging).
#[test]
fn force_ara_only_overrides_the_family_gate() {
    assert!(!ara_entry_points_hidden(true, None, Some("1")));
    assert!(!ara_entry_points_hidden(false, None, Some("1")));
    assert!(!ara_entry_points_hidden(true, Some("0"), Some("1")));
}

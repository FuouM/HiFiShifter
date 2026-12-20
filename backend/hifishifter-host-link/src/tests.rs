use super::*;

fn manifest() -> LinkManifest {
    LinkManifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: link_id(SourceKind::Ara, "REAPER", "a3f1"),
        source_kind: SourceKind::Ara,
        host_label: "REAPER".into(),
        created_unix_ms: 1_770_000_000_000,
        producer: Producer {
            implementation: "hifishifter-ara 0.9.0".into(),
            pid: Some(4212),
        },
        timeline: serde_json::json!({
            "clips": [{"id": "ara-region-1"}],
            "tracks": [{"id": "t"}]
        }),
        host_geometry: serde_json::json!({"clips": [], "tracks": []}),
        sources: vec![SourceEntry {
            key: "ara://vox".into(),
            sample_rate: 48_000,
            channels: 2,
            frames: 1024,
            state: AudioState::Complete,
            file: Some("audio/ab.wav".into()),
            blake3: Some("ab".into()),
            bytes: Some(8192),
            note: None,
        }],
        granted: vec![Capability::Commit, Capability::Audio],
        revisions: Revisions {
            edits: 7,
            model: 42,
        },
        admission: Admission::Strict,
        losses: Vec::new(),
        diagnostics: None,
    }
}

#[test]
fn a_well_formed_manifest_validates() {
    manifest().validate().unwrap();
    let m = manifest();
    assert_eq!(m.clip_count(), 1);
    assert_eq!(m.track_count(), 1);
    assert_eq!(m.audio_summary(), (1, 0, 0));
    assert!(m.grants(Capability::Commit));
    assert!(!m.grants(Capability::GeometryWrite));
}

/// A structure version mismatch must be refused; silently accepting is worse.
#[test]
fn a_future_format_version_is_rejected() {
    let mut m = manifest();
    m.format_version = FORMAT_VERSION + 1;
    assert!(m.validate().unwrap_err().contains("does not match"));
}

#[test]
fn a_foreign_document_is_not_a_link_manifest() {
    let mut m = manifest();
    m.format = "something-else".into();
    assert!(m.validate().unwrap_err().contains("not a link manifest"));
}

/// `partial` without an audio file is **legal**; `complete` without one is a self-contradictory
/// manifest.
#[test]
fn only_states_that_carry_audio_require_a_file() {
    let mut m = manifest();
    m.sources[0].state = AudioState::Partial;
    m.sources[0].file = None;
    m.sources[0].blake3 = None;
    m.sources[0].bytes = None;
    m.sources[0].note = Some("host has not authorised this source yet".into());
    m.validate().unwrap();
    assert_eq!(m.audio_summary(), (0, 1, 0));

    m.sources[0].state = AudioState::Complete;
    assert!(m.validate().unwrap_err().contains("carries audio"));
}

/// All three states must round-trip, and `extern` and `complete` both carry a file.
#[test]
fn audio_states_round_trip_and_drive_the_summary() {
    let mut m = manifest();
    let base = m.sources[0].clone();
    m.sources = vec![
        SourceEntry {
            key: "a".into(),
            state: AudioState::Complete,
            file: Some("audio/a.wav".into()),
            ..base.clone()
        },
        SourceEntry {
            key: "b".into(),
            state: AudioState::Extern,
            file: Some("D:/Media/b.wav".into()),
            ..base.clone()
        },
        SourceEntry {
            key: "c".into(),
            state: AudioState::Partial,
            file: None,
            ..base
        },
    ];
    m.validate().unwrap();
    assert_eq!(m.audio_summary(), (1, 1, 1));
    let text = serde_json::to_string(&m).unwrap();
    assert!(text.contains(r#""state":"extern""#), "{text}");
    let back: LinkManifest = serde_json::from_str(&text).unwrap();
    assert_eq!(back.sources[1].state, AudioState::Extern);
    assert_eq!(back.sources[2].state, AudioState::Partial);
}

/// Missing fields must be tolerated by old readers: `sources` / `granted` / `losses` /
/// `diagnostics` are optional, or a geometry-only manifest could not be read.
#[test]
fn optional_sections_may_be_absent() {
    let minimal = serde_json::json!({
        "format": FORMAT,
        "format_version": FORMAT_VERSION,
        "link_id": "ara:REAPER:a3f1",
        "source_kind": "ara",
        "host_label": "REAPER",
        "created_unix_ms": 1,
        "producer": {"implementation": "test"},
        "timeline": {"clips": []},
        "host_geometry": {"clips": [], "tracks": []},
        "revisions": {"edits": 0, "model": 0},
        "admission": "strict",
    });
    let m: LinkManifest = serde_json::from_value(minimal).unwrap();
    m.validate().unwrap();
    assert!(m.sources.is_empty());
    assert_eq!(m.clip_count(), 0);
    assert!(!m.grants(Capability::Audio));
}

/// ARA admits strictly and the others degrade entry by entry: opposite treatments, so the source
/// decides.
#[test]
fn admission_follows_the_source_kind() {
    assert_eq!(SourceKind::Ara.admission(), Admission::Strict);
    assert_eq!(SourceKind::Capture.admission(), Admission::Degrade);
    assert_eq!(SourceKind::Bridge.admission(), Admission::Degrade);
}

/// `link_id` must be stable and readable, and must not stop looking like an identity just because
/// the host name contains a path separator.
#[test]
fn link_ids_are_stable_and_sanitised() {
    let a = link_id(SourceKind::Ara, "REAPER", "C:/Projects/My Song");
    let b = link_id(SourceKind::Ara, "REAPER", "C:/Projects/My Song");
    assert_eq!(a, b);
    assert!(a.starts_with("ara:REAPER:"), "{a}");
    assert!(!a.contains('/'), "{a}");
    assert!(!a.contains('\\'), "{a}");
    assert_eq!(
        link_id(SourceKind::Bridge, "  ", ""),
        "bridge:unnamed:unnamed"
    );
    assert_ne!(
        link_id(SourceKind::Ara, "REAPER", "x"),
        link_id(SourceKind::Capture, "REAPER", "x")
    );
}

/// The edit payload validates only its own structure; `params` / `tracks` semantics belong to the
/// kernel.
#[test]
fn an_edit_manifest_validates_its_own_envelope() {
    let edit = EditManifest {
        format: EDIT_FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: "ara:REAPER:a3f1".into(),
        base_revisions: Revisions {
            edits: 7,
            model: 42,
        },
        host_geometry: serde_json::json!({"clips": []}),
        params: serde_json::json!({}),
        tracks: serde_json::json!([]),
    };
    edit.validate().unwrap();
    let mut wrong = edit.clone();
    wrong.format_version = 99;
    assert!(wrong.validate().is_err());
    let mut unowned = edit;
    unowned.link_id = "  ".into();
    assert!(unowned.validate().is_err());
}

/// The status file must recognise "this is not for this manifest".
#[test]
fn a_status_only_belongs_to_its_own_link() {
    let status = LinkStatus::initial("ara:REAPER:a3f1", Revisions { edits: 0, model: 3 });
    assert!(status.is_current("ara:REAPER:a3f1"));
    assert!(!status.is_current("ara:REAPER:other"));
}

/// The two counters are unrelated: a host model change must not affect the edit generation.
#[test]
fn revisions_are_independent() {
    let a = Revisions { edits: 3, model: 1 };
    let b = Revisions { edits: 3, model: 9 };
    assert_ne!(a, b);
    assert_eq!(a.edits, b.edits);
}

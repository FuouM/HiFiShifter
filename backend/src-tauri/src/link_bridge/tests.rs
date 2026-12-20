//! Unit-testable receiving side: the pure-data import conversion in [`super::prepare_import`].
//! No `AppState` is built here.

use super::*;
use hifishifter_host_link::{
    link_id, AudioRef, AudioState, Capability, LinkManifest, Producer, Revisions, SourceEntry,
    FORMAT, FORMAT_VERSION,
};

fn temp_root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "hfs-app-link-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// A workspace: one track, one clip, one source.
fn fixture(tag: &str, with_audio: bool) -> (Workspace, LinkManifest, Option<AudioRef>) {
    let workspace = Workspace::at(temp_root(tag));
    let key = "ara://source";
    let audio = with_audio.then(|| {
        let planes = vec![vec![0.1_f32, 0.2, 0.3, 0.4], vec![-0.1, -0.2, -0.3, -0.4]];
        workspace.write_audio(key, 48_000, &planes).unwrap()
    });
    let source = match &audio {
        Some(audio) => SourceEntry {
            key: key.into(),
            sample_rate: 48_000,
            channels: 2,
            frames: 4,
            state: AudioState::Complete,
            file: Some(audio.file.clone()),
            blake3: Some(audio.blake3.clone()),
            bytes: Some(audio.bytes),
            note: None,
        },
        None => SourceEntry {
            key: key.into(),
            sample_rate: 48_000,
            channels: 2,
            frames: 4,
            // Valid geometry, audio missing: the host has not authorised this source yet.
            state: AudioState::Partial,
            file: None,
            blake3: None,
            bytes: None,
            note: Some("host has not authorised this source".into()),
        },
    };
    let manifest = LinkManifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: link_id(SourceKind::Ara, "REAPER", "fixture"),
        source_kind: SourceKind::Ara,
        host_label: "REAPER".into(),
        created_unix_ms: 1,
        producer: Producer {
            implementation: "test".into(),
            pid: None,
        },
        timeline: serde_json::json!({
            "bpm": 120.0,
            "project_sec": 1.0,
            "tracks": [{"id": "t1", "name": "Track", "order": 0}],
            "clips": [{
                "id": "c1", "track_id": "t1", "name": "Clip",
                "start_sec": 0.0, "length_sec": 4.0 / 48_000.0,
                "source_path": key,
                "source_start_sec": 0.0, "source_end_sec": 4.0 / 48_000.0,
                "playback_rate": 1.0,
            }],
        }),
        // The producer computes the baseline; the fixture gives a timeline-shaped projection
        host_geometry: serde_json::json!({"clips": [], "tracks": []}),
        sources: vec![source],
        granted: vec![Capability::Commit, Capability::Audio],
        revisions: Revisions { edits: 0, model: 1 },
        admission: hifishifter_host_link::Admission::Strict,
        losses: Vec::new(),
        diagnostics: None,
    };
    (workspace, manifest, audio)
}

/// Import does not copy audio: the source points at the content-addressed file in the workspace.
#[test]
fn importing_adopts_the_workspace_audio_instead_of_copying_it() {
    let (workspace, manifest, audio) = fixture("adopt", true);
    let audio = audio.unwrap();
    let prepared = prepare_import(&manifest, &workspace, u64::MAX).unwrap();
    assert!(prepared.report.is_clean(), "{:?}", prepared.report);
    assert_eq!(prepared.timeline.clips.len(), 1);

    let adopted = prepared.timeline.clips[0]
        .source_path()
        .as_deref()
        .expect("clip must keep a source");
    // Compare by file: on Windows one path can be written with two separator styles.
    let expected = workspace.resolve(&audio.file);
    assert_eq!(
        std::fs::canonicalize(adopted).unwrap(),
        std::fs::canonicalize(&expected).unwrap(),
        "{adopted}"
    );

    // The directory must hold exactly one file: materialize hit the existing one (no write).
    let files = std::fs::read_dir(workspace.audio_dir()).unwrap().count();
    assert_eq!(files, 1, "导入不得在音频目录里多写一份");
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// A source with missing audio: its clips do not come in, and the report names what and why.
#[test]
fn a_clip_whose_audio_is_missing_is_dropped_with_a_named_reason() {
    let (workspace, manifest, _) = fixture("partial", false);
    let prepared = prepare_import(&manifest, &workspace, u64::MAX).unwrap();
    assert!(prepared.timeline.clips.is_empty());
    assert_eq!(prepared.report.dropped_clips.len(), 1);
    let rejection = &prepared.report.dropped_clips[0];
    assert_eq!(rejection.id, "c1");
    assert!(
        rejection.reason.contains("ara://source"),
        "原因必须指名是哪个素材：{}",
        rejection.reason
    );
    let summary = prepared.report.summary();
    assert!(summary.contains("c1"), "{summary}");
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// Replaced audio must make the import fail, never "read it anyway".
#[test]
fn tampered_audio_fails_the_import() {
    let (workspace, manifest, audio) = fixture("tamper", true);
    let audio = audio.unwrap();
    let path = workspace.resolve(&audio.file);
    // Same header and frame count but different samples: only the digest can detect it.
    let fake = {
        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(
            &mut buffer,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for _ in 0..4 {
            writer.write_sample(0.9_f32).unwrap();
            writer.write_sample(-0.9_f32).unwrap();
        }
        writer.finalize().unwrap();
        buffer.into_inner()
    };
    std::fs::write(&path, fake).unwrap();
    let error = prepare_import(&manifest, &workspace, u64::MAX).unwrap_err();
    assert!(error.contains("does not match its digest"), "{error}");
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// The size budget acts before reading: an oversized source never enters memory.
///
/// Regression: the check used to run after everything was read. A small budget makes a
/// legitimate small file "oversized"; the error carries the file size, not a decoded description.
#[test]
fn a_source_over_the_byte_budget_is_refused_before_reading() {
    let (workspace, manifest, _) = fixture("budget", true);
    // The fixture WAV is about 90 bytes: a budget of 8 always overflows, regardless of content.
    let error = prepare_import(&manifest, &workspace, 8).unwrap_err();
    assert!(error.contains("over the 8 byte limit"), "{error}");
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// The accumulated budget acts inside the loop: sources legal alone fail together.
#[test]
fn cumulative_audio_bytes_over_the_budget_fail_the_import() {
    let (workspace, mut manifest, _) = fixture("cumulative", true);
    let source = manifest.sources[0].clone();
    // The same legal source registered four times (same key, so digests still hold): each is
    // within budget alone (file 100 bytes <= budget 100), decodes to 32 bytes (4 frames x
    // 2 channels x f32), and the fourth exceeds 100: the rejection must come from the
    // accumulated check, not the per-source one.
    for _ in 0..3 {
        manifest.sources.push(source.clone());
    }
    let error = prepare_import(&manifest, &workspace, 100).unwrap_err();
    assert!(
        error.contains("exceeds the 100 byte budget"),
        "拒绝必须来自累计预算：{error}"
    );
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// Manifest byte count differs from the real file: rejected before reading.
#[test]
fn a_declared_size_mismatch_refuses_the_read() {
    let (workspace, mut manifest, _) = fixture("declared", true);
    let declared = manifest.sources[0].bytes.unwrap();
    manifest.sources[0].bytes = Some(declared + 1);
    let error = prepare_import(&manifest, &workspace, u64::MAX).unwrap_err();
    assert!(error.contains("declares"), "{error}");
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// The admission policy is decided by the source (opposite dispositions, not by capability bits).
#[test]
fn admission_follows_the_source_kind() {
    assert_eq!(admission_of(SourceKind::Ara), Admission::Strict);
    assert_eq!(admission_of(SourceKind::Capture), Admission::Degrade);
    assert_eq!(admission_of(SourceKind::Bridge), Admission::Degrade);
    assert_eq!(prefix_for(SourceKind::Ara), "ARA");
    assert_eq!(prefix_for(SourceKind::Capture), "Capture");
    assert_eq!(prefix_for(SourceKind::Bridge), "Host");
}

/// A plain directory is not a workspace; say so clearly when the user drops the wrong thing.
#[test]
fn a_plain_directory_is_not_openable() {
    let root = temp_root("plain");
    let workspace = Workspace::at(root.clone());
    let error = workspace.read_manifest().unwrap_err();
    assert!(error.contains("cannot read"), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}

/// The manifest `link_id` goes into every submit payload; an empty identity must be rejected.
#[test]
fn a_manifest_without_an_identity_is_rejected() {
    let (workspace, mut manifest, _) = fixture("identity", false);
    manifest.link_id = "   ".into();
    assert!(manifest.validate().is_err());
    let _ = std::fs::remove_dir_all(workspace.root());
}

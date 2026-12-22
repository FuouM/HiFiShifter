use super::*;
use crate::AudioState;
use crate::{Admission, Revisions, SourceKind, FORMAT, FORMAT_VERSION};

fn temp_workspace(tag: &str) -> Workspace {
    let root = std::env::temp_dir().join(format!(
        "hfs-link-{tag}-{}-{}",
        std::process::id(),
        crate::now_ms()
    ));
    Workspace::at(root)
}

fn manifest_for(sources: Vec<SourceEntry>) -> LinkManifest {
    LinkManifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: crate::link_id(SourceKind::Ara, "REAPER", "doc"),
        source_kind: SourceKind::Ara,
        host_label: "REAPER".into(),
        created_unix_ms: crate::now_ms(),
        producer: crate::Producer {
            implementation: "test".into(),
            pid: None,
        },
        timeline: serde_json::json!({"clips": [], "tracks": []}),
        host_geometry: serde_json::json!({"clips": [], "tracks": []}),
        sources,
        granted: vec![crate::Capability::Commit],
        revisions: Revisions { edits: 0, model: 1 },
        admission: Admission::Strict,
        losses: Vec::new(),
        diagnostics: None,
    }
}

/// Audio written and read back must be bit-identical.
#[test]
fn audio_round_trips_bit_exactly() {
    let workspace = temp_workspace("audio");
    let planes = vec![
        vec![0.0, 0.5, -0.25, 1.0, -1.0, 1.0 / 3.0],
        vec![1.0, -0.5, 0.25, -1.0, 1.0, -1.0 / 7.0],
    ];
    let reference = workspace.write_audio("k", 48_000, &planes).unwrap();
    assert!(reference.file.starts_with("audio/source-"));
    assert!(workspace.resolve(&reference.file).is_file());

    let entry = SourceEntry {
        key: "k".into(),
        sample_rate: 48_000,
        channels: 2,
        frames: 6,
        state: AudioState::Complete,
        file: Some(reference.file.clone()),
        blake3: Some(reference.blake3.clone()),
        bytes: Some(reference.bytes),
        note: None,
    };
    let loaded = workspace.read_audio(&entry).unwrap();
    assert_eq!(loaded.sample_rate, 48_000);
    assert_eq!(loaded.planes, planes);
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// **Invariant: a relative path in the manifest must not take a read outside the workspace.** A
/// `..` segment must be refused, or one workspace could make this process read any path (the
/// absolute paths of `extern` are allowed by design and do not conflict: only relative paths are
/// judged here).
#[test]
fn a_relative_source_may_not_escape_the_workspace() {
    let workspace = temp_workspace("escape");
    std::fs::create_dir_all(workspace.root()).unwrap();
    let entry = SourceEntry {
        key: "k".into(),
        sample_rate: 48_000,
        channels: 1,
        frames: 1,
        state: AudioState::Complete,
        file: Some("../../../etc/passwd".into()),
        blake3: None,
        bytes: None,
        note: None,
    };
    let error = workspace.read_audio(&entry).unwrap_err();
    assert!(error.contains("outside the workspace"), "{error}");
    let _ = std::fs::remove_dir_all(workspace.root());
}
/// Content addressing: writing the same audio twice yields **one file**, and the second write does
/// not rewrite it.
#[test]
fn identical_audio_is_addressed_by_content_and_not_rewritten() {
    let workspace = temp_workspace("dedup");
    let planes = vec![vec![0.1_f32; 128]];
    let first = workspace.write_audio("k", 44_100, &planes).unwrap();
    let path = workspace.resolve(&first.file);
    let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let second = workspace.write_audio("k", 44_100, &planes).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        stamp,
        "第二次写入必须直接命中已有文件"
    );
    // Different sample rate => different content => another file.
    let other = workspace.write_audio("k", 96_000, &planes).unwrap();
    assert_ne!(other.blake3, first.blake3);
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// **Tampered audio must be refused**: the only defence against "some other audio read in as the
/// user's edit".
#[test]
fn tampered_audio_is_rejected_by_its_digest() {
    let workspace = temp_workspace("tamper");
    let reference = workspace
        .write_audio("k", 48_000, &[vec![0.25; 64]])
        .unwrap();
    let entry = SourceEntry {
        key: "k".into(),
        sample_rate: 48_000,
        channels: 1,
        frames: 64,
        state: AudioState::Complete,
        file: Some(reference.file.clone()),
        blake3: Some(reference.blake3.clone()),
        bytes: Some(reference.bytes),
        note: None,
    };
    workspace.read_audio(&entry).unwrap();

    let path = workspace.resolve(&reference.file);
    let replacement = encode_wav(48_000, &[vec![0.75; 64]]).unwrap();
    std::fs::write(&path, replacement).unwrap();
    let error = workspace.read_audio(&entry).unwrap_err();
    assert!(error.contains("does not match its digest"), "{error}");
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// An entry without `blake3` is still readable (in the `extern` case the host decides the
/// verification policy), but having no file must fail explicitly.
#[test]
fn an_entry_without_a_file_fails_loudly() {
    let workspace = temp_workspace("nofile");
    let entry = SourceEntry {
        key: "k".into(),
        sample_rate: 48_000,
        channels: 1,
        frames: 4,
        state: AudioState::Partial,
        file: None,
        blake3: None,
        bytes: None,
        note: None,
    };
    assert!(workspace
        .read_audio(&entry)
        .unwrap_err()
        .contains("names no file"));
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// `extern` sources use absolute paths and can read files outside the workspace.
#[test]
fn extern_audio_is_read_from_its_absolute_path() {
    let workspace = temp_workspace("extern");
    let outside = std::env::temp_dir().join(format!("hfs-outside-{}.wav", crate::now_ms()));
    let planes = vec![vec![0.2_f32; 32], vec![-0.2_f32; 32]];
    std::fs::write(&outside, encode_wav(44_100, &planes).unwrap()).unwrap();
    let entry = SourceEntry {
        key: "k".into(),
        sample_rate: 44_100,
        channels: 2,
        frames: 32,
        state: AudioState::Extern,
        file: Some(outside.to_string_lossy().into_owned()),
        blake3: Some(audio_digest("k", 44_100, &planes)),
        bytes: None,
        note: None,
    };
    assert_eq!(workspace.read_audio(&entry).unwrap().planes, planes);
    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// The manifest and the edit payload each round-trip, and are **atomically visible** once written
/// (a reader never sees half a file).
#[test]
fn manifests_round_trip_through_the_workspace() {
    let workspace = temp_workspace("manifest");
    workspace.write_manifest(&manifest_for(Vec::new())).unwrap();
    assert!(workspace.looks_like_workspace());
    assert_eq!(workspace.read_manifest().unwrap().host_label, "REAPER");

    let edit = EditManifest {
        format: crate::EDIT_FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: crate::link_id(SourceKind::Ara, "REAPER", "doc"),
        base_revisions: Revisions { edits: 0, model: 1 },
        host_geometry: serde_json::json!({"clips": []}),
        params: serde_json::json!({}),
        tracks: serde_json::json!([]),
    };
    workspace.write_edit(&edit).unwrap();
    assert!(workspace.edit_stamp_ms().is_some());
    assert_eq!(workspace.read_edit().unwrap().link_id, edit.link_id);

    // The temp directory must keep nothing.
    let leftovers: Vec<_> = std::fs::read_dir(workspace.root().join(TMP_DIR))
        .unwrap()
        .flatten()
        .collect();
    assert!(leftovers.is_empty(), "临时文件必须被改名走");

    let status = LinkStatus::initial(&edit.link_id, Revisions { edits: 1, model: 1 });
    workspace.write_status(&status).unwrap();
    assert!(workspace.read_status().unwrap().is_current(&edit.link_id));
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// An overwrite must leave the **complete new version**, not an old/new mixture.
#[test]
fn rewriting_replaces_the_whole_document() {
    let workspace = temp_workspace("rewrite");
    let mut manifest = manifest_for(Vec::new());
    workspace.write_manifest(&manifest).unwrap();
    manifest.host_label = "Cubase".into();
    manifest.link_id = crate::link_id(SourceKind::Ara, "Cubase", "doc");
    workspace.write_manifest(&manifest).unwrap();
    let back = workspace.read_manifest().unwrap();
    assert_eq!(back.host_label, "Cubase");
    assert_eq!(back.link_id, manifest.link_id);
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// Discovery accepts only first-level subdirectories **with a manifest**, sorted by age.
#[test]
fn discovery_lists_only_real_workspaces() {
    let root = std::env::temp_dir().join(format!("hfs-links-{}", crate::now_ms()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(root.join("not-a-workspace")).unwrap();
    let older = Workspace::at(root.join("older"));
    older.write_manifest(&manifest_for(Vec::new())).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let newer = Workspace::at(root.join("newer"));
    newer.write_manifest(&manifest_for(Vec::new())).unwrap();

    let found = workspaces_under(&root);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].root(), newer.root(), "最新的排在最前");
    let _ = std::fs::remove_dir_all(&root);
}

/// The open mark is exclusive; an expired mark can be taken over; it is released after `Drop`.
#[test]
fn the_open_mark_is_exclusive_and_expires() {
    let workspace = temp_workspace("lock");
    workspace.write_manifest(&manifest_for(Vec::new())).unwrap();
    let held = workspace.acquire_open_mark(Some("test"), 60_000).unwrap();
    assert!(workspace.open_mark(60_000).is_some());
    let error = workspace
        .acquire_open_mark(Some("test"), 60_000)
        .unwrap_err();
    assert!(error.contains("already open"), "{error}");
    // Life 0 => an existing mark counts as expired at once and can be taken over.
    let taken = workspace.acquire_open_mark(Some("test"), 0).unwrap();
    drop(held);
    assert!(
        workspace.open_mark(60_000).is_some(),
        "接管之后标记仍在（由接管者持有）"
    );
    drop(taken);
    assert!(workspace.open_mark(60_000).is_none());
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// Orphan temp files left by a crash are swept when a workspace is opened; fresh files must not be
/// deleted by mistake.
#[test]
fn stale_temp_files_are_swept_on_open() {
    let workspace = temp_workspace("sweep");
    workspace.write_manifest(&manifest_for(Vec::new())).unwrap();
    let temp_dir = workspace.root().join(TMP_DIR);
    let fresh = temp_dir.join("fresh.tmp");
    let stale = temp_dir.join("stale.tmp");
    std::fs::write(&fresh, b"fresh").unwrap();
    std::fs::write(&stale, b"stale").unwrap();
    // Set the stale file's mtime back two hours (the threshold is one hour).
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&stale)
        .unwrap();
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
    file.set_times(std::fs::FileTimes::new().set_modified(two_hours_ago))
        .unwrap();
    drop(file);
    // Any write path goes through prepare -> sweep.
    workspace.write_manifest(&manifest_for(Vec::new())).unwrap();
    assert!(!stale.exists(), "超过阈值的孤儿临时文件必须被清扫");
    assert!(
        fresh.exists(),
        "新鲜临时文件可能是另一个进程正在写的，不得误删"
    );
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// A directory that is not a workspace is never mistaken for one.
#[test]
fn a_plain_directory_is_not_a_workspace() {
    let workspace = temp_workspace("plain");
    std::fs::create_dir_all(workspace.root()).unwrap();
    assert!(!workspace.looks_like_workspace());
    assert!(workspace
        .read_manifest()
        .unwrap_err()
        .contains("cannot read"));
    let _ = std::fs::remove_dir_all(workspace.root());
}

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

/// 一份音频写进去、读回来必须逐位相同。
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

/// **不变量：清单里的相对路径不能把读取带到工作区之外。**
///
/// 工作区目录可能来自下载的 zip，清单里的 `file` 由生产者写。`..` 段必须被拒 ——
/// 否则一个工作区就能让本进程去读任意路径（`extern` 的绝对路径是设计允许的，
/// 与这条不冲突：这里只判相对路径）。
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
/// 内容寻址：同一份音频写两次是**同一个文件**，且第二次不重写。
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
    // 采样率不同 ⇒ 内容不同 ⇒ 另一个文件。
    let other = workspace.write_audio("k", 96_000, &planes).unwrap();
    assert_ne!(other.blake3, first.blake3);
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// **篡改过的音频必须被拒**：这是「读到别的音频被当成用户的编辑」的唯一防线。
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

/// 缺 `blake3` 的条目仍可读（`extern` 场景由宿主决定校验策略），
/// 但没有文件必须明确失败。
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

/// `extern` 素材走绝对路径，能读工作区之外的文件。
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

/// 清单与编辑载荷各自往返，且写完之后**原子可见**（读者看不到半个文件）。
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

    // 临时目录不该留下任何东西。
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

/// 覆盖写必须留下**完整的新版本**，而不是新旧混合。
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

/// 发现只认**有清单**的一级子目录，且按新旧排序。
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

/// 打开标记是独占的；过期标记可被接管；`Drop` 后释放。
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
    // 寿命给 0 ⇒ 已有标记立刻算过期，可以接管。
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

/// 崩溃残留的孤儿临时文件在打开工作区时被清扫，新鲜文件不得误删。
#[test]
fn stale_temp_files_are_swept_on_open() {
    let workspace = temp_workspace("sweep");
    workspace.write_manifest(&manifest_for(Vec::new())).unwrap();
    let temp_dir = workspace.root().join(TMP_DIR);
    let fresh = temp_dir.join("fresh.tmp");
    let stale = temp_dir.join("stale.tmp");
    std::fs::write(&fresh, b"fresh").unwrap();
    std::fs::write(&stale, b"stale").unwrap();
    // 把 stale 的 mtime 拨回两小时前（阈值是一小时）。
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&stale)
        .unwrap();
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
    file.set_times(std::fs::FileTimes::new().set_modified(two_hours_ago))
        .unwrap();
    drop(file);
    // 任何写路径都会走 prepare → 清扫。
    workspace.write_manifest(&manifest_for(Vec::new())).unwrap();
    assert!(!stale.exists(), "超过阈值的孤儿临时文件必须被清扫");
    assert!(
        fresh.exists(),
        "新鲜临时文件可能是另一个进程正在写的，不得误删"
    );
    let _ = std::fs::remove_dir_all(workspace.root());
}

/// 非工作区目录不会被误认。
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

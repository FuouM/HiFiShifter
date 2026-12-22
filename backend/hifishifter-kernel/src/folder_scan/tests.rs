use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hfs-folder-scan-{tag}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Top-level media go in this group, subdirectories form groups, non-media and hidden are
/// filtered out.
#[test]
fn scan_groups_by_directory_and_filters_media() {
    let root = temp_dir("basic");
    std::fs::write(root.join("主歌.wav"), b"x").unwrap();
    std::fs::write(root.join("说明.txt"), b"x").unwrap();
    std::fs::write(root.join(".hidden.wav"), b"x").unwrap();
    std::fs::create_dir_all(root.join("Takes")).unwrap();
    std::fs::write(root.join("Takes").join("take2.flac"), b"x").unwrap();

    let flat = collect_folder_media(vec![root.to_string_lossy().into_owned()], None);
    assert_eq!(flat.total_files, 1, "非递归只收本层媒体");
    assert_eq!(flat.groups.len(), 1);
    assert_eq!(flat.groups[0].paths.len(), 1);
    assert!(flat.groups[0].paths[0].ends_with("主歌.wav"));
    assert!(flat.groups[0].has_subdirs, "子目录的存在必须被回报");
    assert!(!flat.truncated);
    assert!(flat.rejected.is_empty());

    let deep = collect_folder_media(
        vec![root.to_string_lossy().into_owned()],
        Some(CollectFolderMediaOptions {
            recursive: true,
            include_hidden: false,
            max_files: None,
        }),
    );
    assert_eq!(deep.total_files, 2);
    // Top-level group first, subdirectory groups after; a subdirectory label is a relative path
    // (the frontend builds the track tree from it).
    assert_eq!(deep.groups.len(), 2);
    assert!(deep.groups[1].label.ends_with("/Takes"));
    assert!(deep.groups[1].paths[0].ends_with("take2.flac"));

    let _ = std::fs::remove_dir_all(&root);
}

/// File system roots and missing paths are rejected and produce **no** empty group.
#[test]
fn scan_rejects_drive_roots_and_missing_paths() {
    // The criterion is "no parent": a drive root on Windows, `/` on Unix. A hard-coded
    // drive-letter path would be a nonexistent relative path on Unix (reason `not_found`), so
    // asserting `drive_root` would fail there; the case only ran on Windows.
    let root_path = if cfg!(windows) { r"C:\" } else { "/" };
    let missing = temp_dir("reject").join("gone");
    let result = collect_folder_media(
        vec![
            root_path.to_string(),
            missing.to_string_lossy().into_owned(),
            VIRTUAL_COMPUTER_PATH.to_string(),
            "   ".to_string(),
        ],
        None,
    );
    assert!(result.groups.is_empty());
    assert_eq!(
        result.rejected.len(),
        3,
        "空白项被静默跳过，其余三条都要有理由"
    );
    let reasons = result
        .rejected
        .iter()
        .map(|entry| entry.reason.as_str())
        .collect::<Vec<_>>();
    assert!(reasons.contains(&"drive_root"));
    assert!(reasons.contains(&"not_found"));
    assert!(reasons.contains(&"virtual_path"));
}

/// Hitting the cap must return `truncated` instead of silently giving half a result.
#[test]
fn scan_reports_truncation_instead_of_silently_cutting() {
    let root = temp_dir("truncate");
    for index in 0..5 {
        std::fs::write(root.join(format!("take{index}.wav")), b"x").unwrap();
    }
    let scan = collect_folder_media(
        vec![root.to_string_lossy().into_owned()],
        Some(CollectFolderMediaOptions {
            recursive: false,
            include_hidden: false,
            max_files: Some(2),
        }),
    );
    assert_eq!(scan.total_files, 2);
    assert!(scan.truncated);
    let _ = std::fs::remove_dir_all(&root);
}

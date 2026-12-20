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

/// 顶层媒体进本组、子目录成组、非媒体与隐藏项被筛掉。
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
    // 顶层组在前，子目录组在后；子目录的 label 是**相对路径**（前端据此建轨道树）。
    assert_eq!(deep.groups.len(), 2);
    assert!(deep.groups[1].label.ends_with("/Takes"));
    assert!(deep.groups[1].paths[0].ends_with("take2.flac"));

    let _ = std::fs::remove_dir_all(&root);
}

/// 文件系统根与不存在的路径被拒绝，且**不**产生空组。
#[test]
fn scan_rejects_drive_roots_and_missing_paths() {
    // 判据是"没有 parent"，因此 Windows 是盘符根、Unix 是 `/`。此前这里硬编码
    // `C:\`，在 Unix 上它只是个不存在的相对路径（理由变成 `not_found`），
    // 断言 `drive_root` 必然失败 —— 该用例只在 Windows 上跑得通。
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

/// 触顶必须回传 `truncated`，而不是静默给半份结果。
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

use super::*;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_render_cache_test_{}_{}_{}",
        tag,
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn write_load_round_trip_and_layout() {
    let base = temp_root("roundtrip");
    let store = Store::new(base.clone());
    store.ensure_dirs().expect("dirs");

    let hash = 0xAB12_3456_7890_CDEFu64;
    let primary: Vec<f32> = (0..32).map(|i| i as f32 * 0.5).collect();
    let secondary: Vec<f32> = (0..32).map(|i| -(i as f32) * 0.25).collect();

    store
        .write(
            EntryKind::Rendered,
            hash,
            48_000,
            7,
            Some("take-a"),
            &primary,
            Some(&secondary),
        )
        .expect("write");

    // 分片目录名 = hash 高 8 位。
    let path = store.path_for(EntryKind::Rendered, hash);
    assert!(path.to_string_lossy().contains("ab"), "{path:?}");
    assert!(path.exists());

    let loaded = store
        .load(EntryKind::Rendered, hash, 48_000, true)
        .expect("load");
    assert_eq!(loaded.primary, primary);
    assert_eq!(loaded.secondary.as_deref(), Some(secondary.as_slice()));
    assert_eq!(loaded.header.take_id.as_deref(), Some("take-a"));

    // 工程归属 / 采样率等元数据经"只读头部"的扫描读取（清理与统计用）。
    let report = store.scan();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].project_id, 7);
    assert_eq!(report.entries[0].sample_rate, 48_000);
    assert!(report.dropped_corrupt == 0 && report.dropped_tmp == 0);

    // 采样率错配 → miss（不会跨采样率误用）。
    assert!(store
        .load(EntryKind::Rendered, hash, 44_100, true)
        .is_none());
    // 类别错配 → miss 并自愈删除。
    // （张力变体已废弃，改用 `Noise` 验证同一条自愈路径。）
    assert!(store.load(EntryKind::Noise, hash, 48_000, true).is_none());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn corrupt_entry_is_dropped_and_reported_as_miss() {
    let base = temp_root("corrupt");
    let store = Store::new(base.clone());
    store.ensure_dirs().expect("dirs");
    let hash = 0x1111_2222_3333_4444u64;
    let primary = vec![0.1f32; 16];
    store
        .write(EntryKind::Rendered, hash, 48_000, 0, None, &primary, None)
        .expect("write");

    let path = store.path_for(EntryKind::Rendered, hash);
    fs::write(&path, b"garbage-not-hsrc").expect("corrupt");

    assert!(store
        .load(EntryKind::Rendered, hash, 48_000, true)
        .is_none());
    assert!(!path.exists(), "corrupt entry must self-heal (removed)");

    let report = store.scan();
    assert!(report.entries.is_empty());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn evict_to_removes_oldest_first() {
    let base = temp_root("evict");
    let store = Store::new(base.clone());
    store.ensure_dirs().expect("dirs");

    for (i, hash) in [0xAA00u64, 0xBB00, 0xCC00].iter().enumerate() {
        let primary = vec![i as f32; 1024];
        store
            .write(EntryKind::Rendered, *hash, 48_000, 0, None, &primary, None)
            .expect("write");
        // 拉开 mtime，确保淘汰顺序确定。
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let before = store.total_bytes();
    assert!(before > 0);
    let (files, bytes) = store.evict_to(before / 2);
    assert!(files >= 1);
    assert!(bytes > 0);

    let report = store.scan();
    assert!(report.total_bytes() <= before / 2);
    assert!(report.entries.len() < 3);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn clear_matching_filters_by_project_and_age() {
    let base = temp_root("clear");
    let store = Store::new(base.clone());
    store.ensure_dirs().expect("dirs");

    let primary = vec![0.0f32; 8];
    store
        .write(EntryKind::Rendered, 1, 48_000, 100, None, &primary, None)
        .expect("write");
    store
        .write(EntryKind::Rendered, 2, 48_000, 200, None, &primary, None)
        .expect("write");

    let (files, _) = store.clear_matching(|entry| entry.project_id == 100);
    assert_eq!(files, 1);

    let report = store.scan();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].project_id, 200);

    // 超龄清理：刚写入的条目不应被删。
    let (files, _) = store.prune_older_than(3_600);
    assert_eq!(files, 0);
    let (files, _) = store.clear_all();
    assert_eq!(files, 1);
    let _ = fs::remove_dir_all(&base);
}

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("hfs-media-paths-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, body: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

/// 有工程 → 落工程素材目录，且目录名是"工程名 + _media"。
#[test]
fn import_target_dir_prefers_project_media_dir() {
    let scratch = Scratch::new("project");
    let project = scratch.path().join("My Song.hshp");
    let local_root = scratch.path().join("local");

    let dir = import_target_dir(Some(&project), Some(&local_root), "session-1")
        .expect("project media dir");
    assert_eq!(dir, scratch.path().join("My Song_media"));
    assert!(!dir.to_string_lossy().contains("unsaved"));
}

/// 没有工程 → 落本地数据根下的未保存会话目录。
#[test]
fn unsaved_session_dir_is_under_local_root() {
    let scratch = Scratch::new("unsaved");
    let local_root = scratch.path().join("local");
    let dir = import_target_dir(None, Some(&local_root), "20260101-000000-abcd")
        .expect("unsaved session dir");
    assert_eq!(
        dir,
        local_root.join(UNSAVED_DIR).join("20260101-000000-abcd")
    );
    assert_eq!(
        unsaved_session_dir(&local_root, "x"),
        local_root.join("unsaved").join("x")
    );
}

/// 两者都不可用 → None（调用方退回临时目录，而不是 panic）。
#[test]
fn import_target_dir_is_none_without_project_and_local_root() {
    assert_eq!(import_target_dir(None, None, "s"), None);
}

/// 保存工程时：文件搬进工程素材目录，路径按新目录改写。
#[test]
fn save_as_moves_unsaved_media_and_rewrites_paths() {
    let scratch = Scratch::new("adopt");
    let session = scratch.path().join("local/unsaved/s1");
    let media = session.join("import_abcd.wav");
    write(&media, b"RIFF");

    let project = scratch.path().join("song.hshp");
    let target = project_media_dir(&project).expect("media dir");
    let moved = move_directory(&session, &target).expect("move");
    assert_eq!(moved, 1);
    assert!(target.join("import_abcd.wav").is_file());
    assert!(!session.exists(), "搬空的会话目录应被删除");

    assert_eq!(
        rebase_path(&media.to_string_lossy(), &session, &target),
        Some(
            target
                .join("import_abcd.wav")
                .to_string_lossy()
                .into_owned()
        )
    );
}

/// 工程已有素材目录时**合并**进去（不是整体 rename），重名加后缀。
#[test]
fn moving_into_an_existing_media_dir_merges_without_overwriting() {
    let scratch = Scratch::new("merge");
    let session = scratch.path().join("session");
    let target = scratch.path().join("song_media");
    write(&session.join("import_a.wav"), b"new");
    write(&target.join("import_a.wav"), b"old");

    let moved = move_directory(&session, &target).expect("move");
    assert_eq!(moved, 1);
    assert_eq!(std::fs::read(target.join("import_a.wav")).unwrap(), b"old");
    assert_eq!(
        std::fs::read(target.join("import_a-1.wav")).unwrap(),
        b"new"
    );
}

/// 不在 `from` 之下的路径一个字都不改。
#[test]
fn rebase_path_leaves_foreign_paths_alone() {
    let from = std::env::temp_dir().join("hfs-media-from");
    let to = std::env::temp_dir().join("hfs-media-to");
    let foreign = std::env::temp_dir().join("hfs-media-foreign").join("a.wav");
    assert_eq!(rebase_path(&foreign.to_string_lossy(), &from, &to), None);
    assert_eq!(rebase_path("   ", &from, &to), None);
}

/// 过期会话被清掉，最近使用过的留下。
#[test]
fn expired_unsaved_sessions_are_pruned() {
    let scratch = Scratch::new("prune");
    let local_root = scratch.path().join("local");
    let old = unsaved_session_dir(&local_root, "old");
    let fresh = unsaved_session_dir(&local_root, "fresh");
    write(&old.join("a.wav"), b"1234");
    write(&fresh.join("b.wav"), b"5678");

    // 把 old 里那个文件的时间往前拨 8 天（"最后一次使用"由它决定）。
    // 【为什么不去改目录的 mtime】Windows 上不能用 OpenOptions 打开目录，
    // 实现也不依赖目录自身的 mtime —— 见 `newest_modified`。
    let eight_days_ago = SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(old.join("a.wav"))
        .unwrap();
    file.set_modified(eight_days_ago).unwrap();
    drop(file);

    let (removed, bytes) = prune_unsaved_sessions(&local_root, UNSAVED_SESSION_TTL);
    assert_eq!(removed, 1, "应删掉一个过期会话");
    assert_eq!(bytes, 4);
    assert!(!old.exists());
    assert!(fresh.join("b.wav").is_file());
}

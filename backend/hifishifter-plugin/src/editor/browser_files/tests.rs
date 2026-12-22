use super::*;
/// After picking a real directory, files with Chinese names are listed; an unselected directory is
/// refused; no arbitrary file read/write is exposed.
#[test]
fn browser_directory_grant_lists_real_files_and_keeps_scope_boundary() {
    let (_model, owner, _) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let dir = std::env::temp_dir().join(format!("hfs-browser-contract-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("元音.wav");
    std::fs::write(&file, b"header fixture").unwrap();
    assert!(editor
        .browser_command("list_directory", &json!({"dirPath":dir}))
        .is_err());
    let selected = editor.grant_browser_directory(&dir).unwrap();
    assert!(Path::new(&selected).is_dir());
    let list = editor
        .browser_command("list_directory", &json!({"dirPath":selected}))
        .unwrap();
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["name"] == "元音.wav" && entry["isDir"] == false));
    assert!(editor
        .browser_path(&dir.parent().unwrap().to_string_lossy())
        .is_err());
    // Writes outside the authorized root are refused (as an error result, not a panic).
    let outside =
        std::env::temp_dir().join(format!("hfs-browser-outside-{}.txt", std::process::id()));
    std::fs::write(&outside, b"keep me").unwrap();
    let denied = editor
        .browser_command(
            "delete_paths",
            &json!({"paths":[outside.to_string_lossy()],"permanent":true}),
        )
        .unwrap();
    assert_eq!(denied["ok"], false, "{denied}");
    assert!(outside.exists(), "未授权路径不得被删除");
    std::fs::remove_file(&outside).unwrap();
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(dir).unwrap();
    editor.close();
}

/// Create directory / rename / delete / name validation, all confined to the authorized root
/// (destructive operations: a missed check lets a `../` write outside the user's directory).
#[test]
fn browser_write_operations_stay_inside_the_granted_root() {
    let (_model, owner, _) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let dir = std::env::temp_dir().join(format!("hfs-browser-write-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let root = editor.grant_browser_directory(&dir).unwrap();

    let created = editor
        .browser_command("create_directory", &json!({"parentDir":root,"name":"素材"}))
        .unwrap();
    let created_dir = PathBuf::from(created.as_str().unwrap());
    assert!(created_dir.is_dir());

    assert!(editor
        .browser_command("create_directory", &json!({"parentDir":root,"name":"素材"}))
        .is_err());
    for name in ["../escape", "a/b", "..", "", "  ", "a:b"] {
        assert!(
            editor
                .browser_command("create_directory", &json!({"parentDir":root,"name":name}))
                .is_err(),
            "名字 {name:?} 必须被拒绝"
        );
    }

    let renamed = editor
        .browser_command(
            "rename_path",
            &json!({"path":created_dir.to_string_lossy(),"newName":"素材2"}),
        )
        .unwrap();
    let renamed_dir = PathBuf::from(renamed.as_str().unwrap());
    assert!(renamed_dir.is_dir());
    assert!(!created_dir.exists());

    let file = renamed_dir.join("a.txt");
    std::fs::write(&file, b"x").unwrap();
    let deleted = editor
        .browser_command(
            "delete_paths",
            &json!({"paths":[file.to_string_lossy()],"permanent":true}),
        )
        .unwrap();
    assert_eq!(deleted["ok"], true);
    assert_eq!(deleted["deleted"], 1);
    assert!(!file.exists());

    assert!(editor
        .browser_command(
            "rename_path",
            &json!({"path":std::env::temp_dir().to_string_lossy(),"newName":"nope"})
        )
        .is_err());

    std::fs::remove_dir_all(&dir).ok();
    editor.close();
}

/// A minimal decodable WAV (16-bit PCM mono); really built because the probes use the real
/// decoder and would reject a WAV-looking file of arbitrary bytes.
fn write_minimal_wav(path: &Path, frames: usize) {
    let sample_rate = 8000_u32;
    let data_len = (frames * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for index in 0..frames {
        bytes.extend_from_slice(&((index % 97) as i16 * 100 - 4800).to_le_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

/// Read-only media probes: readable anywhere inside an authorized root, and outside it only for
/// media extensions. The relaxed `browser_media_path` must allow nothing but reading explicitly
/// named media files; opening directory enumeration too would make the plugin an arbitrary disk
/// read entry.
#[test]
fn browser_media_probe_widens_only_media_reads() {
    let (_model, owner, _) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let dir = std::env::temp_dir().join(format!("hfs-media-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let inside = dir.join("元音.wav");
    write_minimal_wav(&inside, 800);

    let root = editor.grant_browser_directory(&dir).unwrap();
    assert_eq!(
        editor
            .browser_command("get_audio_file_info", &json!({"filePath":inside}))
            .unwrap()["sampleRate"],
        8000
    );
    let preview = editor
        .browser_command(
            "read_audio_preview",
            &json!({"filePath":inside,"maxFrames":100}),
        )
        .unwrap();
    assert_eq!(preview["channels"], 1);
    assert!(
        !preview["pcmBase64"].as_str().unwrap().is_empty(),
        "试听必须真的解出 PCM"
    );
    assert!(!editor
        .browser_command("get_media_audio_streams", &json!({"filePath":inside}))
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());

    // Outside the root: media files can still be probed (picker and dropped files are in no root).
    let outside_dir = std::env::temp_dir().join(format!("hfs-media-out-{}", std::process::id()));
    std::fs::create_dir_all(&outside_dir).unwrap();
    let outside_wav = outside_dir.join("别处.wav");
    write_minimal_wav(&outside_wav, 400);
    assert!(editor
        .browser_command(
            "read_audio_preview",
            &json!({"filePath":outside_wav,"maxFrames":50})
        )
        .is_ok());
    // A non-media extension outside the root is still refused; only media is relaxed.
    let outside_txt = outside_dir.join("笔记.txt");
    std::fs::write(&outside_txt, b"secret").unwrap();
    assert!(editor
        .browser_command("read_audio_preview", &json!({"filePath":outside_txt}))
        .is_err());
    // A relative path is refused too: the host process working directory is unpredictable.
    assert!(editor
        .browser_command("get_audio_file_info", &json!({"filePath":"元音.wav"}))
        .is_err());
    assert!(editor
        .browser_command("read_audio_preview", &json!({"filePath":root}))
        .is_err());

    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&outside_dir).ok();
    editor.close();
}

/// Folder-import scan: recursive grouping inside the authorized root; an unauthorized directory
/// rejects the whole command (a policy violation, not a `rejected` entry: a silent skip would make
/// the caller think the scan finished).
#[test]
fn browser_folder_scan_stays_inside_granted_roots() {
    let (_model, owner, _) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let dir = std::env::temp_dir().join(format!("hfs-folder-scan-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(dir.join("Takes")).unwrap();
    write_minimal_wav(&dir.join("主歌.wav"), 64);
    write_minimal_wav(&dir.join("Takes").join("take2.wav"), 64);
    std::fs::write(dir.join("说明.txt"), b"x").unwrap();

    assert!(
        editor
            .browser_command(
                "collect_folder_media",
                &json!({"dirs":[dir],"options":{"recursive":true}})
            )
            .is_err(),
        "未授权的目录不得被枚举"
    );

    let root = editor.grant_browser_directory(&dir).unwrap();
    let flat = editor
        .browser_command("collect_folder_media", &json!({"dirs":[root]}))
        .unwrap();
    assert_eq!(flat["totalFiles"], 1, "非递归只收本层媒体");
    assert_eq!(flat["groups"][0]["hasSubdirs"], true);
    assert!(flat["groups"][0]["paths"][0]
        .as_str()
        .unwrap()
        .ends_with("主歌.wav"));

    let deep = editor
        .browser_command(
            "collect_folder_media",
            &json!({"dirs":[root],"options":{"recursive":true}}),
        )
        .unwrap();
    assert_eq!(deep["totalFiles"], 2);
    assert_eq!(deep["groups"].as_array().unwrap().len(), 2);

    std::fs::remove_dir_all(&dir).ok();
    editor.close();
}

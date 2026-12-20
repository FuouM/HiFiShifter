use super::*;
/// 选择真实目录后能列出中文文件，未选择目录拒绝；不暴露任意文件读写。
#[test]
fn browser_directory_grant_lists_real_files_and_keeps_scope_boundary() {
    let (_model, owner, _) = super::super::session::tests::fixture();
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
    // 授权根**之外**的写操作被拒绝（以结果里的 error 形式，不是 panic）。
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

/// 建目录 / 改名 / 删除 / 名字收口：全部限制在授权根之内。
///
/// 【为什么这一组必须覆盖】这些是**破坏性**操作。收口一旦漏掉，浏览器里一个
/// `../` 就能把文件写到用户目录之外 —— 而"看起来正常返回"会让用户以为没事。
#[test]
fn browser_write_operations_stay_inside_the_granted_root() {
    let (_model, owner, _) = super::super::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    let dir = std::env::temp_dir().join(format!("hfs-browser-write-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let root = editor.grant_browser_directory(&dir).unwrap();

    // 建目录。
    let created = editor
        .browser_command("create_directory", &json!({"parentDir":root,"name":"素材"}))
        .unwrap();
    let created_dir = PathBuf::from(created.as_str().unwrap());
    assert!(created_dir.is_dir());

    // 重名拒绝。
    assert!(editor
        .browser_command("create_directory", &json!({"parentDir":root,"name":"素材"}))
        .is_err());
    // 路径分隔符与 `..` 不得出现在名字里。
    for name in ["../escape", "a/b", "..", "", "  ", "a:b"] {
        assert!(
            editor
                .browser_command("create_directory", &json!({"parentDir":root,"name":name}))
                .is_err(),
            "名字 {name:?} 必须被拒绝"
        );
    }

    // 改名。
    let renamed = editor
        .browser_command(
            "rename_path",
            &json!({"path":created_dir.to_string_lossy(),"newName":"素材2"}),
        )
        .unwrap();
    let renamed_dir = PathBuf::from(renamed.as_str().unwrap());
    assert!(renamed_dir.is_dir());
    assert!(!created_dir.exists());

    // 写一个文件进去，再永久删除它。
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

    // 未授权路径改名同样拒绝。
    assert!(editor
        .browser_command(
            "rename_path",
            &json!({"path":std::env::temp_dir().to_string_lossy(),"newName":"nope"})
        )
        .is_err());

    std::fs::remove_dir_all(&dir).ok();
    editor.close();
}

/// 最小可解码 WAV（16-bit PCM 单声道）。
///
/// 【为什么要真造一个】媒体探测走的是真解码器：随便写几个字节只会得到"看起来
/// 像 WAV"的文件，解码器会如实拒绝，测试于是测不到正例。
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

/// 只读媒体探测：授权根内一律可读；根外**只有媒体扩展名**可读，其余拒绝。
///
/// 【为什么这条边界值得钉住】`browser_path`（列表/写入）与 `browser_media_path`
/// （只读探测）是两条不同的口子。放宽的那条必须只放宽"读用户显式指过的媒体文件"
/// 这一件事 —— 一旦顺手把目录枚举也放开，插件就成了任意磁盘读取的入口。
#[test]
fn browser_media_probe_widens_only_media_reads() {
    let (_model, owner, _) = super::super::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    let dir = std::env::temp_dir().join(format!("hfs-media-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let inside = dir.join("元音.wav");
    write_minimal_wav(&inside, 800);

    // 授权根内：元信息 / 试听 / 容器音轨表都可读。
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

    // 授权根外：媒体文件仍可探测（导入选择器与拖入的文件不在任何授权根里）。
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
    // 非媒体扩展名在根外仍然拒绝 —— 放宽的只有媒体。
    let outside_txt = outside_dir.join("笔记.txt");
    std::fs::write(&outside_txt, b"secret").unwrap();
    assert!(editor
        .browser_command("read_audio_preview", &json!({"filePath":outside_txt}))
        .is_err());
    // 相对路径同样拒绝：宿主进程的工作目录不可预测，不能作为基准。
    assert!(editor
        .browser_command("get_audio_file_info", &json!({"filePath":"元音.wav"}))
        .is_err());
    // 目录不是文件。
    assert!(editor
        .browser_command("read_audio_preview", &json!({"filePath":root}))
        .is_err());

    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&outside_dir).ok();
    editor.close();
}

/// 目录导入的扫描：授权根内递归分组；未授权目录整条命令拒绝。
///
/// 【为什么未授权是整条拒绝而不是塞进 `rejected`】`rejected` 是给用户看的
/// "这个路径不能导入"（盘符根 / 不存在），而"这个目录你从没选过"是策略违规：
/// 静默跳过会让调用方以为扫完了。
#[test]
fn browser_folder_scan_stays_inside_granted_roots() {
    let (_model, owner, _) = super::super::session::tests::fixture();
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

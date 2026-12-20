use super::*;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hfs-model-store-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// 造一个"像真模型"的目录：三个文件 + 清单。
fn fake_models(root: &Path, marker: u8) {
    for (relative, bytes) in [
        ("fcpe/fcpe.onnx", vec![marker; 32]),
        ("nsf_hifigan/pc_nsf_hifigan.onnx", vec![marker; 48]),
        ("hnsep/hnsep.onnx", vec![marker; 64]),
    ] {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
    }
    let manifest = ModelManifest {
        version: format!("v{marker}"),
        files: vec![
            ModelFile {
                path: "fcpe/fcpe.onnx".into(),
                bytes: 32,
                sha256: String::new(),
            },
            ModelFile {
                path: "nsf_hifigan/pc_nsf_hifigan.onnx".into(),
                bytes: 48,
                sha256: String::new(),
            },
            ModelFile {
                path: "hnsep/hnsep.onnx".into(),
                bytes: 64,
                sha256: String::new(),
            },
        ],
    };
    std::fs::write(
        root.join(MANIFEST_FILE),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

/// 缺文件 / 字节数不符 → 判定为不可用。
#[test]
fn completeness_requires_every_file_at_the_right_size() {
    let dir = scratch("complete");
    fake_models(&dir, 1);
    let manifest = read_manifest(&dir).expect("manifest");
    assert!(looks_complete(&dir, &manifest));

    std::fs::remove_file(dir.join("hnsep/hnsep.onnx")).unwrap();
    assert!(!looks_complete(&dir, &manifest), "缺文件却判定为完整");

    fake_models(&dir, 1);
    std::fs::write(dir.join("fcpe/fcpe.onnx"), vec![1u8; 8]).unwrap();
    assert!(!looks_complete(&dir, &manifest), "字节数不符却判定为完整");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 发布必须把文件与清单都放到目标目录，并且**不留残余的临时目录**。
#[test]
fn publish_moves_files_and_manifest_without_leftovers() {
    let source = scratch("publish-src");
    fake_models(&source, 7);
    let manifest = read_manifest(&source).unwrap();
    let target = scratch("publish-dst").join("nested").join("v7");

    publish(&source, &manifest, &target).expect("publish");
    assert!(looks_complete(&target, &read_manifest(&target).unwrap()));
    assert!(
        !target.with_extension("publishing").exists(),
        "残留了发布临时目录"
    );

    // 硬链接或拷贝都行：内容必须一致。
    assert_eq!(
        std::fs::read(target.join("fcpe/fcpe.onnx")).unwrap().len(),
        32
    );

    let _ = std::fs::remove_dir_all(&source);
    let _ = std::fs::remove_dir_all(target.parent().unwrap().parent().unwrap());
}

/// 覆盖发布：目标已有旧内容时必须被替换，而不是留下混合状态。
#[test]
fn publish_replaces_an_existing_store() {
    let source = scratch("publish-replace");
    fake_models(&source, 9);
    let manifest = read_manifest(&source).unwrap();
    let root = scratch("publish-replace-root");
    let target = root.join("v9");

    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("stale.txt"), b"old").unwrap();

    publish(&source, &manifest, &target).expect("publish");
    assert!(!target.join("stale.txt").exists(), "旧内容没有被清掉");
    assert!(looks_complete(&target, &read_manifest(&target).unwrap()));

    let _ = std::fs::remove_dir_all(&source);
    let _ = std::fs::remove_dir_all(&root);
}

/// 清单缺失 → 不 panic，只是判定为不可用（调用方据此退回 bundle）。
#[test]
fn a_missing_manifest_is_not_an_error() {
    let dir = scratch("no-manifest");
    assert!(read_manifest(&dir).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 仓库里那份 `models.json` 必须与**真实存在的模型文件**对得上。
///
/// 【为什么这条必须有】清单是生成物（`scripts/setup/fetch-models.py --write-manifest`），而
/// 运行时要靠它判断共享库是否可用。清单一旦与文件不符（换了模型没重新生成、
/// 或手工改过），共享库就会被永久判为"不完整"，两个形态每次都退回各自的 bundle
/// —— 重复占用一份权重，且没有任何报错。这条测试让它变成构建失败。
#[test]
fn the_committed_manifest_matches_the_real_model_files() {
    let models =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src-tauri/resources/models");
    if !models.is_dir() {
        // 模型是 git 跟踪的，正常检出一定在；缺失说明这份检出被裁剪过。
        eprintln!("skipping: {} is missing", models.display());
        return;
    }
    let manifest = read_manifest(&models).expect("resources/models/models.json must exist");
    assert!(
        manifest.version.len() == 12 && manifest.version.chars().all(|c| c.is_ascii_hexdigit()),
        "版本号应由内容派生为 12 位十六进制：{}",
        manifest.version
    );
    // 权重自 v0.2 起不再进仓库（scripts/setup/fetch-models.py）：没取过权重的检出
    // 是**清单在、文件不在**的正常状态，不是回归。取过之后再逐条校验字节数 ——
    // 那时缺失就是真的缺了。
    if manifest
        .files
        .iter()
        .any(|file| !models.join(&file.path).is_file())
    {
        eprintln!("skipping: model weights not fetched (run scripts/setup/fetch-models.py)");
        return;
    }
    assert!(
        looks_complete(&models, &manifest),
        "清单里的字节数与实际文件不符 —— 重新运行 scripts/setup/fetch-models.py --write-manifest"
    );
}

/// 共享库路径带版本号：不同版本必须落在不同目录，否则新代码会读到旧权重。
#[test]
fn the_shared_store_is_versioned() {
    let a = shared_store_dir("aaa").expect("shared store");
    let b = shared_store_dir("bbb").expect("shared store");
    assert_ne!(a, b);
    assert!(a.ends_with("aaa"));
    assert!(a.parent().unwrap().ends_with("models"));
}

/// 三个平台都必须能解析出共享库路径；Unix 还允许用户级与系统级候选共存。
#[test]
fn shared_store_is_available_on_every_installer_platform() {
    let dirs = shared_store_dirs("v1");
    assert!(!dirs.is_empty());
    assert!(dirs.iter().all(|dir| dir.ends_with("v1")));
}

/// 非 Windows：解析模型绝不能往用户目录写任何东西。
///
/// 【为什么值得单独钉一条】历史实现在这两条平台上退回本地数据目录，结果是每个
/// 用户首启就往 `~/Library/Caches` / `$XDG_CACHE_HOME` 里多写一份权重 ——
/// 而那正是系统会清理的目录，AppImage 上还必然退化成真拷贝（只读挂载）。
///
/// 【为什么走 resolve_models 而不是公共入口】公共入口读**真实的**用户自备目录；
/// 开发机上若存在它，本断言（source == Bundle）就会被它推翻。注入一个不存在的
/// 路径，把测试与开发机的目录状态解耦。
#[test]
fn resolve_and_register_never_writes_outside_windows() {
    if cfg!(windows) {
        // Windows 上共享库是正常路径，由 publish_* 系列测试覆盖。
        return;
    }
    let bundle = scratch("resolve-bundle");
    fake_models(&bundle, 3);
    let cache_root = crate::app_paths::cache_dir();
    let cache_existed = cache_root.as_ref().map(|dir| dir.exists()).unwrap_or(false);

    let origin = resolve_models(
        &bundle,
        false,
        Path::new("hfs-test-no-such-user-models-dir"),
        false,
    )
    .expect("bundle models are usable");
    assert_eq!(origin.source, ModelSource::Bundle);
    assert!(!origin.published);
    assert!(!origin.user_overlay);
    assert_eq!(origin.version.as_deref(), Some("v3"));

    if let Some(cache_root) = cache_root {
        if !cache_existed {
            assert!(
                !cache_root.exists(),
                "非 Windows 不该建立任何缓存目录：{}",
                cache_root.display()
            );
        }
    }
    let _ = std::fs::remove_dir_all(&bundle);
}

/// 用户自备目录按件覆盖：只放声码器 ⇒ 覆盖生效（`user_overlay`），其余件照常
/// 由安装链兜底；目录里放什么都不影响"来源目录"的忠实性。
#[test]
fn a_user_models_dir_overrides_per_piece() {
    let bundle = scratch("overlay-bundle");
    fake_models(&bundle, 4);
    let user = scratch("overlay-user");
    // 只放一件，且字节数故意与 bundle 清单不符（自备权重没有清单可言）。
    let nsf = user.join("nsf_hifigan");
    std::fs::create_dir_all(&nsf).unwrap();
    std::fs::write(nsf.join("pc_nsf_hifigan.onnx"), vec![9u8; 128]).unwrap();

    let origin = resolve_models(&bundle, false, &user, false).expect("bundle fallback is usable");
    assert!(origin.user_overlay, "自备目录放了一件就该生效");
    assert_eq!(
        origin.source,
        ModelSource::Bundle,
        "来源目录仍是兜底的 bundle"
    );
    assert_eq!(origin.dir, bundle);

    // 空目录/不存在：不生效，也不报错。
    let empty = scratch("overlay-empty");
    let origin = resolve_models(&bundle, false, &empty, false).expect("usable");
    assert!(!origin.user_overlay, "空的自备目录不该生效");
    let origin =
        resolve_models(&bundle, false, Path::new("hfs-test-no-such-dir"), false).expect("usable");
    assert!(!origin.user_overlay, "不存在的自备目录不该生效");

    let _ = std::fs::remove_dir_all(&bundle);
    let _ = std::fs::remove_dir_all(&user);
    let _ = std::fs::remove_dir_all(&empty);
}

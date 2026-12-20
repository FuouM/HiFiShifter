use super::*;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hfs-model-store-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// Builds a "looks like a real model" directory: three files + a manifest.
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

/// A missing file / mismatching byte size is judged unusable.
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

/// Publishing must put the files and the manifest into the target and leave no temp directory
/// behind.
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

    // Hard link or copy are both fine: the content must be identical.
    assert_eq!(
        std::fs::read(target.join("fcpe/fcpe.onnx")).unwrap().len(),
        32
    );

    let _ = std::fs::remove_dir_all(&source);
    let _ = std::fs::remove_dir_all(target.parent().unwrap().parent().unwrap());
}

/// Overwrite publishing: old target content must be replaced, never left in a mixed state.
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

/// A missing manifest must not panic; it is judged unusable (callers fall back to the bundle).
#[test]
fn a_missing_manifest_is_not_an_error() {
    let dir = scratch("no-manifest");
    assert!(read_manifest(&dir).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The repository's `models.json` must match the model files that really exist. The manifest is
/// generated (`scripts/setup/fetch-models.py --write-manifest`) and the runtime relies on it to
/// judge the shared store; a stale manifest would silently make both forms fall back to their own
/// bundles. This test turns that into a build failure.
#[test]
fn the_committed_manifest_matches_the_real_model_files() {
    let models =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src-tauri/resources/models");
    if !models.is_dir() {
        // Models are git-tracked and present in a normal checkout; missing = a trimmed checkout.
        eprintln!("skipping: {} is missing", models.display());
        return;
    }
    let manifest = read_manifest(&models).expect("resources/models/models.json must exist");
    assert!(
        manifest.version.len() == 12 && manifest.version.chars().all(|c| c.is_ascii_hexdigit()),
        "版本号应由内容派生为 12 位十六进制：{}",
        manifest.version
    );
    // Since v0.2 weights are not in the repository (scripts/setup/fetch-models.py): a checkout
    // that never fetched them has the manifest but not the files, which is normal. Once fetched,
    // byte sizes are checked per file and a missing file is really missing.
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

/// The shared-store path carries the version: different versions must land in different
/// directories, or new code reads old weights.
#[test]
fn the_shared_store_is_versioned() {
    let a = shared_store_dir("aaa").expect("shared store");
    let b = shared_store_dir("bbb").expect("shared store");
    assert_ne!(a, b);
    assert!(a.ends_with("aaa"));
    assert!(a.parent().unwrap().ends_with("models"));
}

/// All three platforms must resolve a shared-store path; Unix also allows user-level and
/// system-level candidates to coexist.
#[test]
fn shared_store_is_available_on_every_installer_platform() {
    let dirs = shared_store_dirs("v1");
    assert!(!dirs.is_empty());
    assert!(dirs.iter().all(|dir| dir.ends_with("v1")));
}

/// Non-Windows: resolving models must never write anything into user directories. A past
/// implementation fell back to the local data directory on these platforms, writing a copy of the
/// weights per user into system-cleaned cache directories. The test goes through resolve_models
/// with a non-existent injected path, decoupling it from the developer machine's real
/// user-supplied dir.
#[test]
fn resolve_and_register_never_writes_outside_windows() {
    if cfg!(windows) {
        // On Windows the shared store is the normal path, covered by the publish_* tests.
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

/// The user-supplied dir overrides per file: only a vocoder => the override takes effect
/// (`user_overlay`) while other files come from the install chain; the "source directory" stays
/// faithful.
#[test]
fn a_user_models_dir_overrides_per_piece() {
    let bundle = scratch("overlay-bundle");
    fake_models(&bundle, 4);
    let user = scratch("overlay-user");
    // Only one file, with a byte size deliberately differing from the bundle manifest (user
    // weights have no manifest).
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

    // An empty or non-existent directory: no effect and no error.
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

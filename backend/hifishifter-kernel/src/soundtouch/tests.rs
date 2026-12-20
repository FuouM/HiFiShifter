use super::{normalize_output_len, runtime_library_name, SoundTouchError};

#[test]
fn normalize_output_len_pads_short_output() {
    let out = normalize_output_len(vec![1.0, 2.0, 3.0, 4.0], 2, 4);
    assert_eq!(out.len(), 8);
    assert_eq!(&out[..4], &[1.0, 2.0, 3.0, 4.0]);
    assert_eq!(&out[4..], &[0.0, 0.0, 0.0, 0.0]);
}

#[test]
fn normalize_output_len_truncates_long_output() {
    let out = normalize_output_len(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 2, 2);
    assert_eq!(out, vec![1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn missing_runtime_error_is_clear() {
    let err = SoundTouchError::RuntimeUnavailable(runtime_library_name().to_string());
    assert!(err.to_string().contains(runtime_library_name()));
}

#[test]
fn runtime_library_name_is_pinned() {
    let name = runtime_library_name();
    if cfg!(target_os = "windows") {
        assert_eq!(name, "SoundTouchDLL.dll");
    } else if cfg!(target_os = "macos") {
        assert_eq!(name, "libSoundTouchDLL.dylib");
    } else {
        assert_eq!(name, "libSoundTouchDLL.so");
    }
}

/// **SoundTouch 是可选运行期依赖，不再是链接期 `#[link]`。**
///
/// 【为什么这条是那次「捕获后没有音高原线」的架构回归】链接期依赖时代它恒真，
/// 于是 CLAP 只能关掉整个默认 feature 集来避开 DLL 解析，连带把 `onnx` 也关掉。
/// 现在 `is_available()` 如实反映"DLL 有没有被加载"，且查询本身不碰 CWD / PATH：
/// 找不到就是 false，`time_stretch` 走 Signalsmith，插件照常工作。
#[test]
fn availability_is_a_runtime_fact_not_a_link_time_guarantee() {
    // 不依赖构建产物是否恰好在模块目录：两次查询结果必须一致（OnceLock 只解析一次），
    // 且查询绝不 panic / 绝不因 CWD 里的同名文件而改变。
    let first = super::is_available();
    assert_eq!(super::is_available(), first);
    // 无论 DLL 在不在，FFI wrapper 都必须安全：create 返回空 handle，
    // 计数类返回 0，调用方的既有判据会落到降级分支，而不是 UB。
    let handle = unsafe { super::ffi::soundtouch_createInstance() };
    if !first {
        assert!(handle.is_null(), "DLL 不可用时不得凭空造出句柄");
    }
}

/// 打包布局候选必须覆盖每一种随包部署形态。
///
/// 【为什么逐项钉死】缺一项的表现是打包形态下的静音降级（`is_available()`
/// 变 false、time_stretch 落到 Signalsmith），没有任何崩溃或日志能暴露它；
/// CI 的产物门禁（AppImage / .app 自检）断言的是**文件在哪**，这一条断言的是
/// **加载器往哪找** —— 两份清单必须互为镜像。
/// 安装器版 CLAP 的 SoundTouch 落在全机共享资源目录，路径必须与安装器的
/// `HFS_CLAP_RES_DIR` 一致。
#[cfg(target_os = "windows")]
#[test]
fn the_shared_plugin_resources_dir_is_a_candidate() {
    let path = super::shared_plugin_resource_candidate_at(
        std::path::Path::new("C:/ProgramData"),
        super::runtime_library_name(),
    );
    let normalized = path.to_string_lossy().replace('\\', "/");
    assert_eq!(
        normalized,
        format!(
            "C:/ProgramData/HiFiShifter/plugin-resources/{}",
            super::runtime_library_name()
        )
    );
}

#[cfg(target_os = "windows")]
#[test]
fn shared_programdata_root_falls_back_to_system_drive() {
    let root = super::shared_programdata_root();
    assert!(root.is_absolute(), "{root:?}");
    assert!(
        root.to_string_lossy()
            .to_ascii_lowercase()
            .ends_with("programdata"),
        "{root:?}"
    );
}

#[test]
fn pack_layout_candidates_cover_every_bundled_location() {
    let dir = std::path::Path::new("/app/bin");
    let name = super::runtime_library_name();
    // Path::join('.') 会保留 "/./"，比较前归一掉，Windows 的 '\' 也统一成 '/'。
    let normalize = |path: &str| path.replace('\\', "/").replace("/./", "/");
    let joined: Vec<String> = super::pack_layout_candidates(dir, name)
        .iter()
        .map(|path| normalize(&path.to_string_lossy()))
        .collect();
    for expected in [
        format!("/app/bin/{name}"), // 与二进制同级（NSIS / 便携包 / AppImage 的 usr/bin）
        format!("/app/bin/HiFiShifter-resources/{name}"), // 单文件 CLAP 的私有资源目录
        format!("/app/bin/../lib/HiFiShifter/{name}"), // Linux AppImage 的 REQUIRED_FILES 布局
        format!("/app/bin/../Frameworks/{name}"), // macOS bundle.macOS.frameworks
        format!("/app/bin/../Resources/{name}"), // macOS bundle.macOS.files
        format!("/app/bin/../Resources/macos/{name}"), // macOS ORT dylib 暂存区
    ] {
        assert!(
            joined.contains(&expected),
            "候选里缺 {expected}：{joined:?}"
        );
    }
}

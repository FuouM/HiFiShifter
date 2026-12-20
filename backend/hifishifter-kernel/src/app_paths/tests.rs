use super::*;

/// 三个平台的目录都必须能被用户认出来：产品目录名是唯一看得见的那一层。
#[test]
fn every_user_directory_names_the_product() {
    for (label, dir) in [
        ("config", config_dir()),
        ("local", local_data_dir()),
        ("cache", cache_dir()),
        ("log", log_dir()),
    ] {
        let Some(dir) = dir else {
            // 环境缺少 HOME/APPDATA 时无从判定，跳过（CI 与本地开发都会命中）。
            continue;
        };
        assert!(
            dir.to_string_lossy().contains(PRODUCT_DIR),
            "{label} 目录 {dir:?} 不含 {PRODUCT_DIR}"
        );
    }
}

/// 缓存与日志必须与本地数据分开：`HiFiShifter\cache` / `HiFiShifter\logs` 是
/// 用户与清理工具能安全识别的两层，混进本地数据就再也分不出来。
#[test]
fn caches_and_logs_live_below_the_local_root() {
    #[cfg(windows)]
    {
        let (Some(local), Some(cache), Some(log)) = (local_data_dir(), cache_dir(), log_dir())
        else {
            return;
        };
        assert_eq!(cache, local.join("cache"));
        assert_eq!(log, local.join("logs"));
    }
}

/// 三个平台都必须有明确的共享库落点；Windows 只有一个，Unix 允许用户级
/// 与系统级共存。
#[test]
fn every_installer_platform_has_a_shared_store_root() {
    let dirs = shared_data_dirs();
    assert!(!dirs.is_empty());
    assert!(dirs.iter().all(|dir| dir.ends_with(PRODUCT_DIR)));

    #[cfg(windows)]
    assert_eq!(dirs.len(), 1);

    #[cfg(target_os = "macos")]
    assert!(
        dirs[0].starts_with("/Library"),
        "macOS 的首选共享库应来自统一 pkg 的 /Library 落点：{:?}",
        dirs[0]
    );

    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    assert!(
        dirs.iter().any(|dir| dir.ends_with(PRODUCT_DIR)),
        "Linux 缺少共享库候选：{dirs:?}"
    );

    assert!(shared_data_subdir("models").is_some());
}

/// 旧根的映射必须把子路径整段带过去，且缓存被**拆到**缓存根。
#[test]
fn a_legacy_root_remaps_children_and_splits_caches() {
    let root = LegacyRoot {
        from: PathBuf::from("/legacy/com.arounder.hifishifter/hifishifter"),
        to: PathBuf::from("/new/HiFiShifter"),
        redirects: vec![(
            "waveform_peaks_cache".to_string(),
            PathBuf::from("/new/HiFiShifter/cache/waveform_peaks_cache"),
        )],
    };
    assert_eq!(
        root.remap(Path::new(
            "/legacy/com.arounder.hifishifter/hifishifter/pcm/a.raw"
        )),
        Some(PathBuf::from("/new/HiFiShifter/pcm/a.raw"))
    );
    assert_eq!(
        root.remap(Path::new(
            "/legacy/com.arounder.hifishifter/hifishifter/waveform_peaks_cache/x.hfs"
        )),
        Some(PathBuf::from(
            "/new/HiFiShifter/cache/waveform_peaks_cache/x.hfs"
        ))
    );
    // 不在旧根之下的路径一个字都不动。
    assert_eq!(root.remap(Path::new("/home/user/Music/take.wav")), None);
}

/*
 * ── Android 沙箱根的两级来源 ────────────────────────────────────────
 *
 * 这两个纯函数是"设置存不进去"那个缺陷的判据。它们在**宿主上**也能测，
 * 因为只做字符串解析 —— Android 专属的只剩"读 /proc + 校验 uid"那两步。
 */

#[test]
fn tmpdir_must_look_like_the_app_cache_dir() {
    use std::ffi::OsStr;

    assert_eq!(
        sandbox_root_from_tmpdir(OsStr::new("/data/user/0/com.example.app/cache")),
        Some(PathBuf::from("/data/user/0/com.example.app"))
    );
    // 工作资料的 user id 不是 0：照样成立（这正是"只认 /data/data"做不到的）。
    assert_eq!(
        sandbox_root_from_tmpdir(OsStr::new("/data/user/10/com.example.app/cache")),
        Some(PathBuf::from("/data/user/10/com.example.app"))
    );
    // `/data/local/tmp` 是 shell 的临时目录：**不能**当沙箱根。
    // 旧实现把它原样当成根，于是算出 /data/local/tmp/files/... —— 永远建不出来。
    assert_eq!(
        sandbox_root_from_tmpdir(OsStr::new("/data/local/tmp")),
        None
    );
    // 相对路径、空值、以 cache 结尾但层级不对的路径一律拒绝。
    assert_eq!(sandbox_root_from_tmpdir(OsStr::new("cache")), None);
    assert_eq!(sandbox_root_from_tmpdir(OsStr::new("")), None);
}

#[test]
fn package_name_comes_from_the_process_cmdline() {
    assert_eq!(
        package_name_from_cmdline(b"com.example.app\0--flag\0"),
        Some("com.example.app".to_string())
    );
    // Android 会重命名子进程，但数据目录只按包名算。
    assert_eq!(
        package_name_from_cmdline(b"com.example.app:remote\0"),
        Some("com.example.app".to_string())
    );
    // 读到的不是应用进程（`/system/bin/app_process64` 之类）：宁可 None。
    assert_eq!(package_name_from_cmdline(b"app_process64\0"), None);
    assert_eq!(package_name_from_cmdline(b"\0"), None);
    assert_eq!(package_name_from_cmdline(b""), None);
}

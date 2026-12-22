use super::*;

/// Every platform's directories must be recognizable: the product name is the only visible layer.
#[test]
fn every_user_directory_names_the_product() {
    for (label, dir) in [
        ("config", config_dir()),
        ("local", local_data_dir()),
        ("cache", cache_dir()),
        ("log", log_dir()),
    ] {
        let Some(dir) = dir else {
            // Without HOME/APPDATA nothing can be decided; skip.
            continue;
        };
        assert!(
            dir.to_string_lossy().contains(PRODUCT_DIR),
            "{label} 目录 {dir:?} 不含 {PRODUCT_DIR}"
        );
    }
}

/// Cache and logs must stay separate layers below the local data root.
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

/// Every platform needs an explicit shared-store root; Windows has one, Unix may have user
/// and system level side by side.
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

/// A legacy root remaps whole sub-paths and splits caches into the cache root.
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
    // Paths outside the old root are left untouched.
    assert_eq!(root.remap(Path::new("/home/user/Music/take.wav")), None);
}

/* Android sandbox root: the two pure parsers below run on the host (string parsing only). */

#[test]
fn tmpdir_must_look_like_the_app_cache_dir() {
    use std::ffi::OsStr;

    assert_eq!(
        sandbox_root_from_tmpdir(OsStr::new("/data/user/0/com.example.app/cache")),
        Some(PathBuf::from("/data/user/0/com.example.app"))
    );
    // A work profile's user id is not 0: still works.
    assert_eq!(
        sandbox_root_from_tmpdir(OsStr::new("/data/user/10/com.example.app/cache")),
        Some(PathBuf::from("/data/user/10/com.example.app"))
    );
    // `/data/local/tmp` is the shell's temp directory: it must NOT be the sandbox root.
    assert_eq!(
        sandbox_root_from_tmpdir(OsStr::new("/data/local/tmp")),
        None
    );
    // Relative paths, empty values and wrongly nested `cache` paths are rejected.
    assert_eq!(sandbox_root_from_tmpdir(OsStr::new("cache")), None);
    assert_eq!(sandbox_root_from_tmpdir(OsStr::new("")), None);
}

#[test]
fn package_name_comes_from_the_process_cmdline() {
    assert_eq!(
        package_name_from_cmdline(b"com.example.app\0--flag\0"),
        Some("com.example.app".to_string())
    );
    // Android renames child processes; the data directory is keyed by package name only.
    assert_eq!(
        package_name_from_cmdline(b"com.example.app:remote\0"),
        Some("com.example.app".to_string())
    );
    // Not an app process (`/system/bin/app_process64` and the like): None.
    assert_eq!(package_name_from_cmdline(b"app_process64\0"), None);
    assert_eq!(package_name_from_cmdline(b"\0"), None);
    assert_eq!(package_name_from_cmdline(b""), None);
}

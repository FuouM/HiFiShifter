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

/// SoundTouch is an optional run-time dependency, not a link-time `#[link]`: `is_available()`
/// reports whether the DLL was loaded, and the lookup never touches the CWD / PATH. Not found
/// means false and `time_stretch` uses Signalsmith (the old link-time dependency forced CLAP to
/// disable default features, including `onnx`).
#[test]
fn availability_is_a_runtime_fact_not_a_link_time_guarantee() {
    // Independent of whether the build output sits in the module directory: two queries must
    // agree (OnceLock resolves once) and never panic or change due to a same-named file in the CWD.
    let first = super::is_available();
    assert_eq!(super::is_available(), first);
    // With or without the DLL the FFI wrapper must be safe: create returns a null handle and
    // counters return 0, so callers' checks reach the degraded branch instead of UB.
    let handle = unsafe { super::ffi::soundtouch_createInstance() };
    if !first {
        assert!(handle.is_null(), "DLL 不可用时不得凭空造出句柄");
    }
}

/// Packaging-layout candidates must cover every bundled deployment shape. The CI artifact gate
/// asserts where the files are; this asserts where the loader looks, so the two lists must mirror
/// each other. A missing entry degrades silently. The installer CLAP's SoundTouch lives in the
/// machine-wide shared resource directory, which must match the installer's `HFS_CLAP_RES_DIR`.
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
    // Path::join('.') keeps "/./"; normalise it and Windows '\' to '/' before comparing.
    let normalize = |path: &str| path.replace('\\', "/").replace("/./", "/");
    let joined: Vec<String> = super::pack_layout_candidates(dir, name)
        .iter()
        .map(|path| normalize(&path.to_string_lossy()))
        .collect();
    for expected in [
        format!("/app/bin/{name}"), // next to the binary (NSIS / portable / AppImage usr/bin)
        format!("/app/bin/HiFiShifter-resources/{name}"), // single-file CLAP private resources
        format!("/app/bin/../lib/HiFiShifter/{name}"), // Linux AppImage REQUIRED_FILES layout
        format!("/app/bin/../Frameworks/{name}"), // macOS bundle.macOS.frameworks
        format!("/app/bin/../Resources/{name}"), // macOS bundle.macOS.files
        format!("/app/bin/../Resources/macos/{name}"), // macOS ORT dylib staging
    ] {
        assert!(
            joined.contains(&expected),
            "候选里缺 {expected}：{joined:?}"
        );
    }
}

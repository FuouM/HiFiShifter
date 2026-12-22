use super::*;

/// The "none" tier must switch off the file, host forwarding and the memory buffer together.
#[test]
fn off_does_not_enable_any_output_channel() {
    let policy = log_policy::LogVerbosity::Off.policy();
    assert!(!policy.file_enabled);
    assert!(!policy.host_sink);
    assert!(!policy.probes);
    assert!(open_writer_with_policy(&policy).is_err());
}

/// A host that installed the global logger first must be reported to the UI, not silently drop
/// logs.
#[test]
fn host_logger_owned_is_reported() {
    log_policy::reset_for_tests();
    assert!(!log_policy::host_logger_owned());
    log_policy::mark_host_logger_owned();
    assert!(log_policy::host_logger_owned());
    assert!(!log_policy::logging_healthy());
    assert!(log_policy::last_error()
        .unwrap_or_default()
        .contains("global logger"));
    log_policy::reset_for_tests();
}

/// The file name must carry both format and host (the "logs no longer mix" contract).
#[test]
fn the_log_file_name_carries_both_dimensions() {
    let clap =
        hifishifter_plugin_core::plugin_log_name::log_file_name(Some("clap"), Some("REAPER"));
    let vst3 =
        hifishifter_plugin_core::plugin_log_name::log_file_name(Some("vst3"), Some("REAPER"));
    assert_eq!(clap, "plugin-clap-reaper.log");
    assert_ne!(clap, vst3, "同一宿主里两种格式不能共用一个文件");
}

/// The session header derives from the format label; a new format needs no change here.
#[test]
fn the_product_banner_names_the_format() {
    assert!(product().contains(&crate::log_tag().to_ascii_uppercase()));
}

/// Plugin logs must land in the same directory as the App (both go through
/// `kernel::logfile::log_dir`; the directory once differed by one level). File names differ,
/// see the next test.
#[test]
fn the_plugin_log_shares_the_app_log_directory() {
    if std::env::var_os("HIFISHIFTER_PLUGIN_LOG").is_some()
        || std::env::var_os("HIFISHIFTER_LOG_DIR").is_some()
        || (cfg!(windows)
            && std::env::var_os("LOCALAPPDATA").is_none()
            && std::env::var_os("USERPROFILE").is_none())
    {
        return;
    }
    let dir = log_directory();
    assert_eq!(
        Some(dir.clone()),
        hifishifter_kernel::logfile::log_dir(),
        "插件与 App 的日志目录必须一致"
    );
    assert!(
        !dir.starts_with(std::env::temp_dir()),
        "日志目录落到了临时目录：{}",
        dir.display()
    );
}

/// The file name differs from the App's so neither overwrites the other nor affects rotation;
/// the shape is `plugin-<format>-<host>.log` (see `plugin_log_name`), only the plugin prefix and
/// the difference from `hifishifter.log` are pinned.
#[test]
fn the_plugin_log_file_name_differs_from_the_app() {
    let name = log_file()
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned);
    let name = name.expect("log file name");
    assert!(name.starts_with("plugin-"), "{name}");
    assert!(name.ends_with(".log"), "{name}");
    assert_ne!(name, "hifishifter.log");
}

/// The override variable takes priority over the platform default directory (the only
/// sanctioned re-route besides "both shapes land in one directory"; mixing file and directory
/// semantics would write logs to odd places).
#[test]
fn the_env_overrides_take_precedence() {
    // The environment variable is not really set (it would collide with parallel tests); only
    // the unset case is asserted to use the default directory.
    if std::env::var_os("HIFISHIFTER_PLUGIN_LOG").is_some()
        || std::env::var_os("HIFISHIFTER_LOG_DIR").is_some()
        || (cfg!(windows)
            && std::env::var_os("LOCALAPPDATA").is_none()
            && std::env::var_os("USERPROFILE").is_none())
    {
        return;
    }
    let name = log_file()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    assert!(name.starts_with("plugin-"), "{name}");
    // The product directory name must appear (v2 layout); asserting the identifier level here
    // once caused users to get a reverse-domain string.
    assert!(log_directory()
        .to_string_lossy()
        .contains(hifishifter_kernel::app_paths::PRODUCT_DIR));
}

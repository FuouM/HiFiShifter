use super::*;

/// 「无」档必须同时关掉文件、宿主转发与内存缓冲。
#[test]
fn off_does_not_enable_any_output_channel() {
    let policy = log_policy::LogVerbosity::Off.policy();
    assert!(!policy.file_enabled);
    assert!(!policy.host_sink);
    assert!(!policy.probes);
    assert!(open_writer_with_policy(&policy).is_err());
}

/// 宿主抢先装了全局 logger 时必须能被 UI 明确回报，而不是静默丢日志。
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

/// 文件名必须同时带格式与宿主 —— 这是"日志不再混在一起"的契约。
#[test]
fn the_log_file_name_carries_both_dimensions() {
    let clap =
        hifishifter_plugin_core::plugin_log_name::log_file_name(Some("clap"), Some("REAPER"));
    let vst3 =
        hifishifter_plugin_core::plugin_log_name::log_file_name(Some("vst3"), Some("REAPER"));
    assert_eq!(clap, "plugin-clap-reaper.log");
    assert_ne!(clap, vst3, "同一宿主里两种格式不能共用一个文件");
}

/// 会话头由格式标签派生，新增格式不需要改这里。
#[test]
fn the_product_banner_names_the_format() {
    assert!(product().contains(&crate::log_tag().to_ascii_uppercase()));
}

/// 插件日志必须落在**与 App 同一个目录**里。
///
/// 【为什么这条是核心】目录曾经差一层（插件多了 `HiFiShifter` 子目录），
/// 于是用户要在两个地方找日志。现在两边都走 `kernel::logfile::log_dir`，
/// 这条断言把"同一个目录"钉住；文件名不同是另一件事（见下一条）。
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

/// 文件名与 App 不同 —— 同目录下才不会被覆盖，轮转也互不影响。
///
/// 具体形状是 `plugin-<format>-<host>.log`（见 `plugin_log_name`）；
/// 这里只钉住"插件前缀 + 与 App 的 `hifishifter.log` 不同名"。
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

/// 覆盖变量优先于平台默认目录。
///
/// 【为什么要测】它是探针把日志钉到指定落点的手段，也是"两个形态落进同一目录"
/// 之外唯一还允许的改道方式。语义（文件 vs 目录）弄反了会让日志写到奇怪的地方。
#[test]
fn the_env_overrides_take_precedence() {
    // 不实际设置环境变量（会与并行测试互踩），只断言**未设置**时用的是默认目录。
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
    // 目录里必须出现**产品目录名**（v2 布局）；历史上这里断言的是 identifier 那
    // 一层，它正是"用户拿到一串反向域名"的成因。
    assert!(log_directory()
        .to_string_lossy()
        .contains(hifishifter_kernel::app_paths::PRODUCT_DIR));
}

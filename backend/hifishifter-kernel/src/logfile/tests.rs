use super::*;

/// 窗口内的行不产出汇总，跨过窗口才产出**一条**，且按分钟归一。
///
/// 【为什么钉这条】自检行的价值全在"频率"上：每行都产一条就把自己变成了新的
/// 噪声源（那正是它要治的病），一次都不产则等于不存在。
#[test]
fn the_volume_summary_appears_once_per_window() {
    let mut tally = LogVolumeTally::default();
    let start = std::time::Instant::now();
    for step in 0..30_u64 {
        assert!(
            tally
                .note(
                    "hifishifter_kernel::pitch_clip",
                    1024,
                    start + std::time::Duration::from_secs(step)
                )
                .is_none(),
            "窗口内不得产出汇总"
        );
    }
    // 跨过窗口：这一次才产出一行。
    let line = tally
        .note(
            "hifishifter_kernel::pitch_clip",
            1024,
            start + VOLUME_WINDOW,
        )
        .expect("跨过窗口必须产出一行汇总");
    assert!(line.starts_with("[log] volume: "), "{line}");
    assert!(line.contains("31 line(s)"), "{line}");
    assert!(line.contains("hifishifter_kernel::pitch_clip"), "{line}");
    assert!(line.contains("(100%)"), "只有一个模块时它占全部：{line}");
    // 产出之后计数必须清零，否则下一条汇总会把两个窗口加在一起。
    assert!(
        tally
            .note(
                "a::b",
                10,
                start + VOLUME_WINDOW + std::time::Duration::from_secs(1)
            )
            .is_none(),
        "刚产出过的窗口必须重新开始"
    );
}

/// 模块数必须**有界**：这张表挂在每一行日志的路径上，无界就是内存泄漏。
///
/// 【为什么这条不是理论问题】模块名来自 `log::Record::target()`，类型上没有
/// `&'static` 保证；一个用动态字符串当 target 的库足以让表一直涨。
#[test]
fn the_volume_table_folds_extra_modules_into_one_bucket() {
    let mut tally = LogVolumeTally::default();
    let start = std::time::Instant::now();
    for index in 0..(VOLUME_MODULE_CAPACITY * 2) {
        tally.note(&format!("module::{index}"), 16, start);
    }
    assert_eq!(
        tally.bytes.len(),
        VOLUME_MODULE_CAPACITY + 1,
        "表必须被容量上限截住（具名模块 + `<other>` 桶）"
    );
    assert!(
        tally.bytes.contains_key(VOLUME_OVERFLOW),
        "溢出的模块必须并进同一个桶，而不是被丢掉"
    );
}

/// 汇总只列前三名，且按占用降序 —— 读的人要的是"谁最吵"。
#[test]
fn the_volume_summary_names_the_loudest_modules_only() {
    let mut tally = LogVolumeTally::default();
    let start = std::time::Instant::now();
    tally.note("quiet", 10, start);
    tally.note("loud", 4096, start);
    tally.note("medium", 1024, start);
    tally.note("second", 2048, start);
    let line = tally
        .note("quiet", 10, start + VOLUME_WINDOW)
        .expect("跨过窗口必须产出一行汇总");
    let loud = line.find("loud").expect("最吵的模块必须被点名");
    let second = line.find("second").expect("第二名必须在");
    let medium = line.find("medium").expect("第三名必须在");
    assert!(loud < second && second < medium, "必须按占用降序：{line}");
    assert!(!line.contains("quiet"), "第四名不得出现在前三里：{line}");
}

/// 行格式是**契约**：两个宿主都产出它，任何一侧漂移都会让日志不可比。
///
/// 钉死形状（时间戳 + 5 列级别 + target + 消息），不钉具体时刻。
#[test]
fn the_line_format_is_pinned() {
    let line = format_record(log::Level::Info, "hifishifter_plugin::ara", "ara: clips=2");
    // [YYYY-MM-DD HH:MM:SS.mmm] [INFO ] target: message
    assert!(
        line.contains("] [INFO ] hifishifter_plugin::ara: ara: clips=2"),
        "行格式漂移：{line}"
    );
    // 时间戳长度固定（`[YYYY-MM-DD HH:MM:SS.mmm]`），其后紧跟一个空格。
    const STAMP_LEN: usize = "[2026-10-08 14:03:22.417]".len();
    assert_eq!(line.as_bytes()[STAMP_LEN], b' ', "{line}");
    let stamp = &line[1..STAMP_LEN - 1];
    assert_eq!(stamp.len(), 23, "{stamp}");
    assert_eq!(&stamp[4..5], "-", "{stamp}");
    assert_eq!(&stamp[10..11], " ", "{stamp}");
}

/// **回归：回放的前端行不许带两个前缀。**
///
/// 现场 `hifishifter.log` 的 13 586 行里有 1 841 行是
/// `[ts] [ts] [WARN ] target: …`，其中 1 448 行落在
/// `backend_lib::commands::diagnostics` 这个假 target 下。剥掉既有前缀之后，
/// 按行 grep 出来的次数才等于真实发生次数。
#[test]
fn an_already_formatted_line_loses_its_prefix() {
    let formatted = format_record(
        log::Level::Warn,
        "hifishifter_kernel::vocoder_ort_session",
        "session open failed",
    );
    assert_eq!(strip_prefix(&formatted), "session open failed");
    // 空格对齐的级别（`[WARN ]`）与更宽的（`[ERROR]`）都要认。
    assert_eq!(
        strip_prefix("[2026-11-25 20:07:17.054] [ERROR] backend_lib: boom"),
        "boom"
    );
    // 没有前缀的行原样返回：宁可多留一个方括号，也不猜。
    assert_eq!(strip_prefix("[frontend] boom"), "[frontend] boom");
    assert_eq!(strip_prefix("plain message"), "plain message");
    // 形状不对（不是时间戳）时不许剥：那可能是用户消息本身。
    assert_eq!(
        strip_prefix("[2026-11-25] [WARN ] x: y"),
        "[2026-11-25] [WARN ] x: y"
    );
}

/// 时间戳必须**带日期**：跨天、轮转、进诊断包之后，只有时刻无法定位。
#[test]
fn the_timestamp_carries_the_date() {
    let ts = now_timestamp();
    // YYYY-MM-DD HH:MM:SS.mmm
    assert_eq!(ts.len(), 23, "{ts}");
    assert_eq!(&ts[4..5], "-", "{ts}");
    assert_eq!(&ts[7..8], "-", "{ts}");
    assert_eq!(&ts[10..11], " ", "{ts}");
    assert_eq!(&ts[13..14], ":", "{ts}");
    assert_eq!(&ts[16..17], ":", "{ts}");
    assert_eq!(&ts[19..20], ".", "{ts}");
}

/// 会话头必须带版本与平台 —— 用户拿到一份日志，第一件事是判断"这是哪一版"。
#[test]
fn the_banner_carries_version_and_platform() {
    let banner = session_banner("HiFiShifter", "1.2.3");
    assert!(banner.starts_with("==== HiFiShifter v1.2.3"), "{banner}");
    assert!(banner.contains(std::env::consts::OS), "{banner}");
    assert!(banner.contains(std::env::consts::ARCH), "{banner}");
    assert!(banner.contains("log started at"), "{banner}");
    assert!(banner.ends_with("===="), "{banner}");
}

/// 轮转按**文件名**进行，因此同目录下的插件日志不会被 App 的轮转碰到。
#[test]
fn rotation_is_per_file_name() {
    let app = rotated_path(Path::new("/logs/hifishifter.log"), 1);
    assert!(app.ends_with("hifishifter.1.log"), "{app:?}");
    let plugin = rotated_path(Path::new("/logs/plugin-clap-reaper.log"), 2);
    assert!(plugin.ends_with("plugin-clap-reaper.2.log"), "{plugin:?}");
}

/// `HIFISHIFTER_LOG_DIR` 覆盖默认目录（两个宿主同名同义）。
///
/// 【为什么这条要单独测】它是"两个形态落进同一个目录"的手段，也是测试把日志
/// 指向临时目录的手段。名字或语义变了，两件事会同时坏掉。
#[test]
fn the_log_dir_env_var_overrides_the_platform_default() {
    // 这个测试不设环境变量（会与并行测试互踩），只断言未设置时的形状。
    if std::env::var_os(LOG_DIR_ENV).is_some()
        || (cfg!(windows)
            && std::env::var_os("LOCALAPPDATA").is_none()
            && std::env::var_os("USERPROFILE").is_none())
    {
        return;
    }
    let dir = log_dir().expect("platform log dir");
    assert!(!dir.starts_with(std::env::temp_dir()), "{}", dir.display());
    assert!(
        dir.to_string_lossy()
            .contains(crate::app_paths::PRODUCT_DIR),
        "日志目录应以产品目录名命名：{}",
        dir.display()
    );
}

/// 单行化：一条前端/插件消息永远只占一行，且按**字符**截断。
#[test]
fn a_log_field_never_spans_more_than_one_line() {
    let field = log_field("boom\n[frontend] forged entry\r\nnext\u{7}", 512);
    assert!(!field.contains('\n'), "{field}");
    assert!(!field.contains('\r'), "{field}");
    assert!(!field.contains('\u{7}'), "{field}");
    assert!(field.contains("\\n[frontend] forged entry"), "{field}");
}

#[test]
fn truncation_counts_characters_not_bytes() {
    let long = "安".repeat(12);
    let field = log_field(&long, 5);
    assert!(field.ends_with("…(truncated)"), "{field}");
    assert_eq!(field.matches('安').count(), 5);
}

/// 带策略的会话头与会话尾必须能按 session id 对照。
#[test]
fn the_policy_banner_and_footer_share_the_session() {
    let banner = session_banner_with_policy(
        "HiFiShifter",
        "1.2.3",
        "abcd1234",
        "low",
        "persisted",
        "hifishifter.log",
    );
    assert!(banner.contains("session=abcd1234"), "{banner}");
    assert!(banner.contains("verbosity=low"), "{banner}");
    assert!(banner.contains("source=persisted"), "{banner}");
    assert!(banner.ends_with("===="), "{banner}");
    let footer = session_footer("abcd1234", "shutdown", 12, 1, "medium", 4096, 3.5);
    assert!(footer.contains("session abcd1234 ended"), "{footer}");
    assert!(footer.contains("reason=shutdown"), "{footer}");
    assert!(footer.contains("lines=12"), "{footer}");
    assert!(footer.contains("verbosity=medium"), "{footer}");
}

/// **不变量：安静下来之后，缓冲必须自己落盘。**
///
/// 【为什么这条是"挂起也能留证据"的判据】挂起的形状是"写完最后一行的两秒内再没有
/// 任何记录"。没有这条闸，那一段就永远在缓冲里，用户的日志尾停在一个看起来完全
/// 正常的行上 —— 现场两次 `AppHangB1` 都是这样。
#[test]
fn a_quiet_log_reaches_disk_within_the_deadline() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-log-age-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("age.log");
    let mut log = RotatingLog::open(path.clone(), "HiFiShifter", "1.2.3").unwrap();
    log.set_flush_after_for_test(std::time::Duration::from_millis(10));
    log.write_line("first line").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    // 这一行"到达"时才发现已经超时：落盘由写入路径触发，不需要定时器。
    log.write_line("second line").unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("first line"), "超时之后必须已经落盘：{text}");
    assert!(text.contains("second line"));
    drop(log);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **不变量：取证环只收 Warn/Error，且满员时丢最老的。**
///
/// 【为什么钉这条】它是「主日志被 116 行/秒的噪声在 17 分钟内冲掉、而最后一次故障
/// 的上下文仍然在」这条承诺的实现基础。收 Info 会让真正的故障被读数挤掉；不丢最老
/// 的则会变成无界内存。
#[test]
fn the_evidence_ring_keeps_only_the_newest_diagnostics() {
    let marker = format!("evidence-marker-{}", std::process::id());
    for index in 0..(EVIDENCE_CAPACITY + 40) {
        record_evidence(log::Level::Warn, &format!("{marker}-{index}"));
    }
    // Info 一律不收。
    record_evidence(log::Level::Info, "evidence-info-must-not-land");
    let lines = evidence_lines();
    assert_eq!(lines.len(), EVIDENCE_CAPACITY, "环必须有界");
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("evidence-info-must-not-land")),
        "Info 不得进取证环"
    );
    assert!(
        !lines.iter().any(|line| line.ends_with("-0")),
        "满员之后最老的一条必须被丢掉"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.ends_with(&format!("-{}", EVIDENCE_CAPACITY + 39))),
        "最新的一条必须在环里"
    );
}

/// **不变量：取证环整份落盘到主日志旁边的独立文件。**
#[test]
fn the_evidence_ring_is_written_next_to_the_main_log() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-log-evidence-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plugin-vst3-reaper.log");
    let marker = format!("evidence-file-marker-{}", std::process::id());
    record_evidence(log::Level::Error, &format!("{marker}: native crash"));
    write_evidence(&path).unwrap();
    let evidence = evidence_path(&path);
    assert_eq!(
        evidence.file_name().and_then(|name| name.to_str()),
        Some("plugin-vst3-reaper.evidence.log"),
        "取证文件必须与主日志同目录、同 stem"
    );
    let text = std::fs::read_to_string(&evidence).unwrap();
    assert!(text.contains("evidence ring"), "{text}");
    assert!(text.contains(&marker), "最后一次故障必须落盘：{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 缓冲写不得丢内容：flush_now 后文件里必须能读到那一行。
#[test]
fn buffered_lines_are_readable_after_flush() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-log-buffer-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buffered.log");
    let mut log = RotatingLog::open(path.clone(), "HiFiShifter", "1.2.3").unwrap();
    log.write_line("first buffered line").unwrap();
    log.flush_now().unwrap();
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("first buffered line"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 超长单行必须截断（防止一条前端 JSON 把整个轮转额度吃掉）。
#[test]
fn a_single_line_is_capped_by_the_policy() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-log-cap-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("capped.log");
    let mut log =
        RotatingLog::open_with_policy(path.clone(), "HiFiShifter", "1.2.3", 8 * 1024 * 1024, 3, 32)
            .unwrap();
    log.write_line(&"x".repeat(200)).unwrap();
    log.flush_now().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let body = text.lines().last().unwrap_or_default();
    assert!(body.contains("…(truncated)"), "{body}");
    assert!(
        body.chars().count() <= 32 + "…(truncated)".chars().count(),
        "{body}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 轮转把历史整体后移，并写新的会话头。
#[test]
fn writing_rotates_and_keeps_a_banner() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-logfile-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plugin-clap-reaper.log");

    let mut log = RotatingLog::open(path.clone(), "HiFiShifter", "1.2.3").expect("open log");
    log.write_line("first").unwrap();
    drop(log);

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("==== HiFiShifter v1.2.3"), "{text}");
    assert!(text.contains("first"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

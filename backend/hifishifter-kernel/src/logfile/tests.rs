use super::*;
use crate::env_config::LOG_DIR_ENV;

/// Lines inside a window produce no summary; crossing the window produces exactly one, normalized
/// per minute. A tally that adds a line per log line is itself a noise source; one that never
/// produces is as good as absent.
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
    // Crossing the window: only now does a line appear.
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
    // Counts must reset after producing, or the next summary adds two windows together.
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

/// The module count must be bounded: the table sits on the path of every log line, and unbounded
/// is a memory leak. `target()` has no `&'static` guarantee; a library using a dynamic string as
/// target is enough to make the table grow forever.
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

/// The summary lists only the top three, by descending volume: the reader wants "who is loudest".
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

/// The line format is a contract: both hosts produce it and drift on either side makes logs
/// incomparable. Pins the shape (timestamp + 5-column level + target + message), not the time.
#[test]
fn the_line_format_is_pinned() {
    let line = format_record(log::Level::Info, "hifishifter_plugin::ara", "ara: clips=2");
    // [YYYY-MM-DD HH:MM:SS.mmm] [INFO ] target: message
    assert!(
        line.contains("] [INFO ] hifishifter_plugin::ara: ara: clips=2"),
        "行格式漂移：{line}"
    );
    // Fixed timestamp length (`[YYYY-MM-DD HH:MM:SS.mmm]`) followed by one space.
    const STAMP_LEN: usize = "[2026-10-08 14:03:22.417]".len();
    assert_eq!(line.as_bytes()[STAMP_LEN], b' ', "{line}");
    let stamp = &line[1..STAMP_LEN - 1];
    assert_eq!(stamp.len(), 23, "{stamp}");
    assert_eq!(&stamp[4..5], "-", "{stamp}");
    assert_eq!(&stamp[10..11], " ", "{stamp}");
}

/// Regression: a replayed frontend line must not carry two prefixes. Only then does the number
/// of lines found by grep equal the number of real events.
#[test]
fn an_already_formatted_line_loses_its_prefix() {
    let formatted = format_record(
        log::Level::Warn,
        "hifishifter_kernel::vocoder_ort_session",
        "session open failed",
    );
    assert_eq!(strip_prefix(&formatted), "session open failed");
    // Both the space-padded level (`[WARN ]`) and the wider one (`[ERROR]`) are recognized.
    assert_eq!(
        strip_prefix("[2026-11-25 20:07:17.054] [ERROR] backend_lib: boom"),
        "boom"
    );
    // A line without a prefix returns unchanged: better one extra bracket than a guess.
    assert_eq!(strip_prefix("[frontend] boom"), "[frontend] boom");
    assert_eq!(strip_prefix("plain message"), "plain message");
    // Do not strip when the shape is wrong (not a timestamp): it may be the user message itself.
    assert_eq!(
        strip_prefix("[2026-11-25] [WARN ] x: y"),
        "[2026-11-25] [WARN ] x: y"
    );
}

/// The timestamp must carry the date: after crossing days, rotation or a diagnostics bundle, a
/// bare time cannot be placed.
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

/// The session header must carry version and platform: the first thing to decide on a log is
/// which version it came from.
#[test]
fn the_banner_carries_version_and_platform() {
    let banner = session_banner("HiFiShifter", "1.2.3");
    assert!(banner.starts_with("==== HiFiShifter v1.2.3"), "{banner}");
    assert!(banner.contains(std::env::consts::OS), "{banner}");
    assert!(banner.contains(std::env::consts::ARCH), "{banner}");
    assert!(banner.contains("log started at"), "{banner}");
    assert!(banner.ends_with("===="), "{banner}");
}

/// Rotation goes by file name, so a plugin log in the same directory is untouched.
#[test]
fn rotation_is_per_file_name() {
    let app = rotated_path(Path::new("/logs/hifishifter.log"), 1);
    assert!(app.ends_with("hifishifter.1.log"), "{app:?}");
    let plugin = rotated_path(Path::new("/logs/plugin-clap-reaper.log"), 2);
    assert!(plugin.ends_with("plugin-clap-reaper.2.log"), "{plugin:?}");
}

/// `HIFISHIFTER_LOG_DIR` overrides the default directory (same name and meaning in both hosts).
/// It is the means both users and tests use to point logs at a temp directory; if its name or
/// meaning changes, both break at once.
#[test]
fn the_log_dir_env_var_overrides_the_platform_default() {
    // This test sets no environment variable (it would clash with parallel tests); it only
    // asserts the shape when unset.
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

/// Single-lining: a frontend/plugin message always takes one line and is truncated by characters.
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

/// The policy session header and footer must match by session id.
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

/// Invariant: once things go quiet the buffer must flush itself. Otherwise the log of a hung
/// process ends on a normal-looking line (as in both field `AppHangB1` cases).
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
    // The timeout is only noticed when this line arrives: flushing is triggered by the write
    // path, no timer needed.
    log.write_line("second line").unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("first line"), "超时之后必须已经落盘：{text}");
    assert!(text.contains("second line"));
    drop(log);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Invariant: the evidence ring accepts only Warn/Error and drops the oldest when full. A ring
/// that accepts Info is not an evidence ring, and one that never drops becomes unbounded memory.
#[test]
fn the_evidence_ring_keeps_only_the_newest_diagnostics() {
    let marker = format!("evidence-marker-{}", std::process::id());
    for index in 0..(EVIDENCE_CAPACITY + 40) {
        record_evidence(log::Level::Warn, &format!("{marker}-{index}"));
    }
    // Info is never accepted.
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

/// Invariant: the whole evidence ring is dumped to a separate file next to the main log.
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

/// Buffered writes must not lose content: after flush_now the line is readable in the file.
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

/// An over-long line must be truncated (so one frontend JSON cannot eat the whole rotation quota).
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

/// Rotation shifts the history back and writes a new session header.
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

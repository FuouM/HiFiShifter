//! 日志文件的位置、行格式与会话头 —— 独立 App 与 ARA 插件**共用同一份**。
//!
//! 【为什么必须有这个模块】"日志"这件事此前被写了两遍：App 在 `src-tauri/src/logging.rs`
//! 里有一套目录解析 + 行格式 + 会话头 + 轮转，插件在 `hifishifter-plugin/src/diagnostics.rs`
//! 里另有一套。代价是用户看到的**两份日志完全不像同一个产品** —— 插件那份没有日期、
//! 没有版本号、没有时间戳、不轮转，而 App 那份全都有。两个形态的日志还要放进同一个
//! 目录（见 `log_dir`），并排出现时差异只会更刺眼。
//!
//! 因此目录、格式、会话头、轮转只有这一处实现，两个宿主都调它。目录本身由
//! [`crate::app_paths`] 计算（与 [`crate::config_location`] 是同一个原则：
//! **同一件事只有一处实现**）。
//!
//! 两个宿主各自保留的差异只有一处，且是真实的：
//! - App 用 stderr 管道 + tee 线程，为了**顺带捕获第三方库直接写 stderr 的输出**
//!   （ORT / vslib / cpal 都不走 `log` 门面）。所以它逐行给 stderr 补时间戳，
//!   用的是 [`stamp`]。
//! - 插件跑在宿主进程里，没有自己的 stderr 可接管，直接由 `log::Log` 实现写文件，
//!   用的是 [`format_record`]。
//!
//! 两者产出的**最终行格式完全一致**。

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// 覆盖日志目录的环境变量（两个宿主同名同义）。
pub use crate::app_paths::LOG_DIR_ENV;

/// 单个日志文件大小上限，超过后轮转。
pub const MAX_LOG_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// 保留的历史日志份数（`.1.log` 起）。
pub const MAX_ROTATED_LOGS: usize = 3;
/// 每写入多少行检查一次轮转（避免每行都做一次 `metadata` 系统调用）。
pub const ROTATION_CHECK_INTERVAL: u64 = 256;
/// 默认单行上限（按**字符**计）。可由 `RotatingLog::open_with_policy` 覆盖。
pub const DEFAULT_MAX_LINE_CHARS: usize = 4096;
/// 缓冲写阈值：累积到这个字节数就落一次盘（详见 `RotatingLog` 的说明）。
pub const FLUSH_THRESHOLD_BYTES: usize = 64 * 1024;

/// 缓冲的**最长存活时间**：到点就落盘，不看字节数。
///
/// 【为什么字节阈值一个人不够】"进程被卡住"不是一条日志，它是一个时刻：此后再没有任何
/// 记录到达，于是 64 KiB 的阈值永远填不满，缓冲里的最后一段随进程一起消失。现场两次
/// `AppHangB1` 的日志尾都是**一行看起来很正常的启动行**，而真正卡住的那一分钟全在
/// 缓冲里 —— 那正是唯一能回答"卡在哪把锁上"的证据。
///
/// 【为什么是 2 秒】一次挂起判定（`HFS_STALL_MS` 默认 2 s）加上 Windows 把窗口画成
/// "未响应"的时间量级。2 秒的代价是空闲期每 2 秒一次 `write` + `flush`，可以忽略。
pub const FLUSH_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(2);

/// 时间戳格式：**带日期**。
///
/// 【为什么必须带日期】旧实现只写 `%H:%M:%S%.3f`，日期仅存在于会话头。但日志会跨天、
/// 会轮转、会被打进诊断包 —— 一旦离开会话头的上下文，"14:03:22" 就无法定位到哪一天。
pub const TIMESTAMP_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.3f";

/// 平台默认日志目录；无法确定时为 `None`（不 panic —— 日志写不出不该让宿主起不来）。
///
/// 【为什么只是一条转发】目录解析是"日志"这件事的一部分，不是宿主的能力差异。插件与
/// 独立 App 必须写进**同一个目录**，两份实现就一定会分家（此前正是如此：插件多了
/// `HiFiShifter` 一层子目录）。唯一的事实来源是 [`crate::app_paths::log_dir`]：
///
/// | 平台 | 路径 |
/// | --- | --- |
/// | Windows | `%LOCALAPPDATA%\HiFiShifter\logs` |
/// | macOS | `~/Library/Logs/HiFiShifter` |
/// | Linux | `$XDG_STATE_HOME/HiFiShifter/logs`（缺省 `~/.local/state`） |
///
/// 可用环境变量 `HIFISHIFTER_LOG_DIR` 覆盖（两个宿主同名同义）。
pub fn log_dir() -> Option<PathBuf> {
    crate::app_paths::log_dir()
}

/// 会话头：版本、平台、以及本次会话的起始时刻。
///
/// 【为什么要版本号】用户事后拿到一份日志时，第一件要判断的事就是"这是哪一版"。
/// 插件日志此前完全没有这一行，于是每份日志都得先问用户"你装的是哪个版本"。
pub fn session_banner(product: &str, version: &str) -> String {
    format!(
        "==== {product} v{} ({} {}) log started at {} ====",
        crate::build_info::display_version(version),
        std::env::consts::OS,
        std::env::consts::ARCH,
        now_timestamp()
    )
}

/// 本次会话的短标识（8 位十六进制）。
///
/// 【为什么不用完整 UUID】会话头/尾要在用户贴出来的日志里一眼能对照；8 位十六进制
/// 在单个用户目录里足够区分，又不会把每一行都撑长。进程级只生成一次。
pub fn short_session_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seed = NEXT.fetch_add(1, Ordering::Relaxed)
        ^ std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
        ^ (std::process::id() as u64) << 17;
    // xorshift64* 的一步混合：只为生成可读的短 id，不用于安全用途。
    let mixed = seed
        .wrapping_mul(0x2545_F491_4F6C_DD1D)
        .rotate_left(29)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{mixed:08x}")
}

/// 把任意文本压成**单行、有字符上限**的日志字段。
///
/// 【为什么连换行也要转义】日志按行读、按行 grep：一条带 `\n` 的 message 能凭空
/// 伪造出整条假日志（log injection，CWE-117）。两个宿主与策略自证行共用这一份实现。
pub fn log_field(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars.saturating_mul(2)));
    let mut truncated = false;
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            truncated = true;
            break;
        }
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    if truncated {
        out.push_str("…(truncated)");
    }
    out
}

/// 剥掉一行**已经带前缀**的日志原文的前缀（`[ts] [LVL ] target: `）。
///
/// 【为什么必须剥】前端把自己的格式化行整行回传，后端再经 `log` 门面写一次 ——
/// 同一行于是有两个时间戳、两个级别、两个 target。现场 `hifishifter.log` 的 13 586
/// 行里有 1 841 行如此（13.5%），其中 1 448 行落在
/// `backend_lib::commands::diagnostics` 这个**假 target** 下。双前缀不只是难看：
/// 按行 grep 出来的次数与真实发生次数不再一致，按 target 统计也会把前端行算进后端。
///
/// 【为什么是"剥前缀"而不是"重新格式化"】我们只能确定**自己写出来的那种前缀**
/// （`format_record` 的形状）该剥；其余一律原样保留，宁可多留一个方括号，也不猜。
pub fn strip_prefix(line: &str) -> &str {
    let mut rest = line.trim_start();
    let Some(after_open) = rest.strip_prefix('[') else {
        return rest;
    };
    let Some((stamp, tail)) = after_open.split_once(']') else {
        return rest;
    };
    if !looks_like_timestamp(stamp) {
        return rest;
    }
    rest = tail.trim_start();
    if let Some(after_level_open) = rest.strip_prefix('[') {
        if let Some((level, tail)) = after_level_open.split_once(']') {
            if is_level_tag(level.trim()) {
                rest = tail.trim_start();
                // 【必须按 ": " 切】target 自己带 `::`（`crate::module`），
                // 按第一个 `:` 切会把 `hifishifter_kernel` 当成 target，
                // 剩下的 `::vocoder…` 就留在"消息"里了。target 不含空格，
                // 因此第一个 ": " 一定落在 target 与消息之间。
                if let Some((target, tail)) = rest.split_once(": ") {
                    if is_target_tag(target) {
                        rest = tail.trim_start();
                    }
                }
            }
        }
    }
    rest
}

/// `YYYY-MM-DD HH:MM:SS.mmm`（`TIMESTAMP_FORMAT`）—— 只认形状，不解析时间。
fn looks_like_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && bytes[10] == b' '
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19)
}

fn is_level_tag(text: &str) -> bool {
    matches!(text, "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR")
}

/// target 是 `crate::module` 形状：不含空白、只由标识符字符与 `::` 组成。
fn is_target_tag(text: &str) -> bool {
    !text.is_empty()
        && !text.contains(char::is_whitespace)
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '-' | '.'))
}

/// 带策略自证的会话头（旧 `session_banner` 保持同形，见其单测）。
///
/// 追加的 `session / verbosity / source / policy / file` 段回答排障第一问：
/// "这一段沉默是哪次会话、哪一档"。
pub fn session_banner_with_policy(
    product: &str,
    version: &str,
    session_id: &str,
    verbosity: &str,
    source: &str,
    file_name: &str,
) -> String {
    let base = session_banner(product, version);
    let base = base.strip_suffix("====").unwrap_or(&base);
    format!(
        "{base} | session={session_id} | verbosity={verbosity} | source={source} | policy={} | file={file_name} ====",
        crate::log_policy::POLICY_VERSION
    )
}

/// 会话尾：正常退出与 panic 都写它，用户才能区分「日志被截断」和「会话结束了」。
///
/// 【为什么要带 `bytes` 与 `lines_per_sec`】「日志被噪声撑爆」此前是一个**不可见**
/// 的事实：用户只看到日志轮转得很快，却没有任何一行说「本次会话写了多少」。有了
/// 这两个数，`lines_per_sec > 50` 就是一条可判定的告警（见 `RotatingLog::write_line`）。
pub fn session_footer(
    session_id: &str,
    reason: &str,
    lines: u64,
    rotations: u64,
    verbosity: &str,
    bytes: u64,
    lines_per_sec: f64,
) -> String {
    format!(
        "==== HiFiShifter session {session_id} ended at {} | reason={reason} | lines={lines} | bytes={bytes} | lines_per_sec={lines_per_sec:.1} | rotations={rotations} | verbosity={verbosity} ====",
        now_timestamp()
    )
}

/// 一条 `log` 记录的完整行（含时间戳、级别、target）。
///
/// 形如 `[2026-10-08 14:03:22.417] [INFO ] hifishifter_plugin::ara: ara: clips=2`。
/// 级别补齐到 5 列，行与行之间才对齐。
pub fn format_record(level: log::Level, target: &str, message: &str) -> String {
    format!("[{}] [{:<5}] {target}: {message}", now_timestamp(), level)
}

/// 给一行**原文**（未经 `log` 门面的 stderr 输出）补时间戳。
///
/// 供 App 的 tee 线程使用：第三方库直接写 stderr 的那部分没有级别也没有 target，
/// 能补的只有时间戳。
pub fn stamp(body: &str) -> String {
    format!("[{}] {body}", now_timestamp())
}

/// 当前本地时刻，按 [`TIMESTAMP_FORMAT`] 格式化。
pub fn now_timestamp() -> String {
    chrono::Local::now().format(TIMESTAMP_FORMAT).to_string()
}

/// `hifishifter.log → hifishifter.1.log → … → hifishifter.{MAX}.log` 的命名。
///
/// 以**文件名**（而非目录）为准，因此同一目录下的 `hifishifter.log` 与 `plugin-<format>-<host>.log`
/// 各自轮转、互不影响 —— 两个形态的日志放在一起时这一点是必须的。
///
/// 两个宿主各自决定自己的文件名（App 用 `hifishifter.log`，插件按格式与宿主分文件），
/// 所以这里没有"日志文件名"常量；`fallback` 只在传入路径没有文件名时用得上。
pub fn rotated_path(path: &Path, index: usize) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("hifishifter.log");
    let rotated = file_name.split_once('.').map_or_else(
        || format!("{file_name}.{index}.log"),
        |(stem, ext)| format!("{stem}.{index}.{ext}"),
    );
    path.with_file_name(rotated)
}

/// 当前日志文件及历史轮转（当前在前；仅返回存在的文件）。供诊断包导出使用。
pub fn rotated_files(current: &Path) -> Vec<PathBuf> {
    rotated_files_with_limit(current, MAX_ROTATED_LOGS)
}

/// 按策略给定的历史份数枚举轮转件（高档保留更多上下文）。
pub fn rotated_files_with_limit(current: &Path, max_files: usize) -> Vec<PathBuf> {
    let mut files = vec![current.to_path_buf()];
    for index in 1..=max_files {
        let rotated = rotated_path(current, index);
        if rotated.exists() {
            files.push(rotated);
        }
    }
    files
}

/// 取证环的容量（条）。
///
/// 【为什么是 512】一次故障的上下文通常只有几十条（一串告警 + 几条读数）；512 条
/// 足够覆盖它，又不至于把内存当缓冲用（每行上限 4 KiB ⇒ 最坏 2 MiB）。
pub const EVIDENCE_CAPACITY: usize = 512;
/// 取证文件的大小上限。
pub const MAX_EVIDENCE_BYTES: u64 = 2 * 1024 * 1024;
/// 取证文件保留的历史份数（`.1` 起）。
pub const MAX_ROTATED_EVIDENCE: usize = 1;

static EVIDENCE: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

fn evidence_ring() -> &'static Mutex<VecDeque<String>> {
    EVIDENCE.get_or_init(|| Mutex::new(VecDeque::with_capacity(EVIDENCE_CAPACITY)))
}

/// 记一条取证行（**只收 Error / Warn** 与调用方显式要求留证的事件）。
///
/// # 为什么需要它
///
/// 主日志会被自己的噪声冲掉：现场实测 116 行/秒，8 MiB × 3 的轮转在 17 分钟内就被
/// 写满 —— 也就是说**崩溃现场会比崩溃本身先消失**。取证环是一份固定大小的、只留
/// 故障信号的副本，随主日志轮转 / panic / 会话尾整份落盘到 `<日志名>.evidence.log`。
/// 于是即使主日志被冲掉，最后一次故障的上下文仍然在。
///
/// 【为什么不依赖「下一条日志到达」】与 `FLUSH_MAX_AGE` 同一条纪律：取证不能等下一次
/// 事件，因为下一次事件可能永远不会来（进程已经挂了）。
pub fn record_evidence(level: log::Level, line: &str) {
    if !matches!(level, log::Level::Error | log::Level::Warn) {
        return;
    }
    let Ok(mut ring) = evidence_ring().lock() else {
        return;
    };
    if ring.len() >= EVIDENCE_CAPACITY {
        ring.pop_front();
    }
    ring.push_back(log_field(line, DEFAULT_MAX_LINE_CHARS));
}

/// 取证文件的路径：与主日志同目录、同 stem，后缀 `.evidence.log`。
pub fn evidence_path(main: &Path) -> PathBuf {
    let file_name = main
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("hifishifter.log");
    let stem = file_name
        .split_once('.')
        .map_or(file_name, |(stem, _)| stem);
    main.with_file_name(format!("{stem}.evidence.log"))
}

/// 取证环里的行（诊断包与用例读它）。
pub fn evidence_lines() -> Vec<String> {
    evidence_ring()
        .lock()
        .map(|ring| ring.iter().cloned().collect())
        .unwrap_or_default()
}

/// 把取证环整份落盘（主日志轮转 / panic / 会话尾时调用）。
///
/// 【为什么每次都整份重写】它是一条**环形**副本，增量追加需要一个跨进程的偏移账本，
/// 而它的体积上界只有 2 MiB。整份重写让「文件内容 = 环内容」这条不变式永远成立，
/// 读的人不必考虑追加点。
pub fn write_evidence(main: &Path) -> std::io::Result<()> {
    let lines = evidence_lines();
    if lines.is_empty() {
        return Ok(());
    }
    let path = evidence_path(main);
    let mut body = String::new();
    let mut bytes = 0_usize;
    // 从**尾部**往上取：环满时最老的行先被丢掉，落盘时也一样（最近的最重要）。
    for line in lines.iter().rev() {
        if bytes + line.len() + 1 > MAX_EVIDENCE_BYTES as usize {
            break;
        }
        bytes += line.len() + 1;
        body.insert_str(0, &format!("{line}\n"));
    }
    let header = format!(
        "==== HiFiShifter evidence ring | {} line(s) | captured at {} ====\n",
        lines.len(),
        now_timestamp()
    );
    // 旧的一代整体后移一位（只保留 `MAX_ROTATED_EVIDENCE` 份）。
    for index in (1..MAX_ROTATED_EVIDENCE).rev() {
        let from = rotated_path(&path, index);
        if from.exists() {
            let _ = std::fs::rename(&from, rotated_path(&path, index + 1));
        }
    }
    if path.exists() {
        let _ = std::fs::rename(&path, rotated_path(&path, 1));
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)?;
    file.write_all(header.as_bytes())?;
    file.write_all(body.as_bytes())?;
    file.flush()
}

/// 日志体量自检的窗口长度（见 [`LogVolumeTally`]）。
///
/// 【为什么是 60 s】读日志的人在事后问的是"这一段里日志涨得多快"。更短的窗口会
/// 让汇总行自己变成噪声（一分钟一条 × 每个模块），更长的窗口则在一次 84 秒的会话
/// 里可能一次都不触发 —— 而那正是最需要它的场合。
pub const VOLUME_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// 汇总行列出的模块个数（按占用排序取前几名）。
pub const VOLUME_TOP_MODULES: usize = 3;

/// 体量表最多跟踪多少个**具名**模块（其余并入 `<other>`）。
///
/// 【为什么需要上限】模块名来自 `log::Record::target()`，正常情况下就是编译期固定
/// 的模块路径（几十个）。但类型上没有 `&'static str` 的保证，于是"某个库用动态
/// 字符串当 target"这件事可以让这张表无界增长 —— 而它挂在**每一行日志**的路径上。
/// 上限让"最坏情况"退化成一行的丢失，而不是一次内存泄漏。
///
/// 【为什么表的实际容量是这个数 + 1】`<other>` 桶本身也占一格：具名模块填满之后
/// 新来的模块只能并进去，而那个桶此前可能还不存在。
pub const VOLUME_MODULE_CAPACITY: usize = 64;

/// 超出 [`VOLUME_MODULE_CAPACITY`] 之后所有模块共用的桶名。
const VOLUME_OVERFLOW: &str = "<other>";

/// 人类可读的字节数（`412 KiB` / `1.4 MiB`）。
fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// 按模块累计日志体积，到窗口边界产出一行 `[log] volume` 汇总。
///
/// # 为什么需要它
///
/// "日志被一个模块吃掉"这件事**自己不会报出来**。现场一份 84 秒的会话写了 8.3 MB，
/// 其中 57.3% 来自 `hifishifter_kernel::pitch_clip` —— 而没有任何一行日志说过这件事。
/// 于是"日志太多"只能靠人把文件拉下来按模块数一遍，而 8 MiB 的轮转早就把事故现场
/// 冲掉了。这一行让日志自己回答"谁在写、写多快"。
///
/// # 为什么按模块而不是按级别
///
/// "太吵"的责任几乎总落在某个模块的某几条打点上（逐 clip 一行、逐块一行）。按级别
/// 统计只会得到"INFO 占 90%"，那对定位没有任何帮助。
///
/// # 为什么由日志器自己喂
///
/// 调用方永远不知道自己那行会被写几次、会不会被轮转丢弃、会不会被截断 —— 只有真正
/// 写出去的那一刻才知道体积。因此计数发生在 `log::Log::log` 里，而不是各个打点上。
///
/// # 为什么不会无界
///
/// 键是 `log::Record::target()`，它的类型是 `&'static str` —— 也就是编译期就固定的
/// 模块路径。这张表的大小因此被**二进制里的模块数**决定，与运行期数据无关。
#[derive(Default)]
pub struct LogVolumeTally {
    window_start: Option<std::time::Instant>,
    /// 模块（`record.target()`）→ 本窗口内写出去的字节数。
    ///
    /// 【为什么是 `String` 而不是 `&'static str`】`log::Record::target()` 的类型没有
    /// `&'static` 的保证（它只借 `Record` 的生命周期），因此键必须能独立存在。
    /// 代价只在**首次见到某个模块**时付一次分配：热路径上走 `get_mut`，不构造键。
    bytes: std::collections::HashMap<String, u64>,
    /// 本窗口内的行数。
    lines: u64,
    /// 本窗口内的总字节数（= `bytes` 各项之和，另存一份省掉每次求和）。
    total: u64,
}

impl LogVolumeTally {
    /// 记一行；到达窗口边界时返回这一窗口的汇总行（否则 `None`）。
    ///
    /// `now` 由调用方传入：这个函数每行都要跑一次，读时钟本身可以接受，但**测试**
    /// 需要一条确定性的时间轴。
    pub fn note(&mut self, module: &str, bytes: usize, now: std::time::Instant) -> Option<String> {
        let start = *self.window_start.get_or_insert(now);
        let bytes = bytes as u64;
        // 【热路径不分配】命中时 `get_mut` 直接加；只有第一次见到这个模块才构造键。
        if let Some(counter) = self.bytes.get_mut(module) {
            *counter = counter.saturating_add(bytes);
        } else {
            let bucket = if self.bytes.len() >= VOLUME_MODULE_CAPACITY {
                VOLUME_OVERFLOW
            } else {
                module
            };
            let counter = self.bytes.entry(bucket.to_owned()).or_insert(0);
            *counter = counter.saturating_add(bytes);
        }
        self.total = self.total.saturating_add(bytes);
        self.lines = self.lines.saturating_add(1);
        let elapsed = now.saturating_duration_since(start);
        if elapsed < VOLUME_WINDOW {
            return None;
        }
        let line = self.take_summary(elapsed);
        self.window_start = Some(now);
        Some(line)
    }

    /// 取走当前窗口的汇总行，并把计数清零。
    fn take_summary(&mut self, elapsed: std::time::Duration) -> String {
        // 按分钟归一：窗口长度不是常量（日志一停就是几分钟），只报绝对值会让人
        // 误以为"这几分钟比刚才安静"，其实只是窗口被拉长了。
        let seconds = elapsed.as_secs_f64().max(1.0);
        let per_minute = |bytes: u64| (bytes as f64) * 60.0 / seconds;
        let mut rows: Vec<(String, u64)> = self.bytes.drain().collect();
        // 同量时按名字排，保证两次运行的输出可比（`HashMap` 的迭代顺序不稳定）。
        rows.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let total = self.total;
        let lines = self.lines;
        self.total = 0;
        self.lines = 0;
        let mut line = format!(
            "[log] volume: {} in {lines} line(s) over {:.0}s ({}/min); top:",
            format_bytes(total),
            seconds,
            format_bytes(per_minute(total) as u64),
        );
        for (index, (module, bytes)) in rows.iter().take(VOLUME_TOP_MODULES).enumerate() {
            if index > 0 {
                line.push(',');
            }
            let share = if total == 0 {
                0.0
            } else {
                (*bytes as f64) * 100.0 / total as f64
            };
            line.push_str(&format!(
                " {} {}/min ({share:.0}%)",
                module,
                format_bytes(per_minute(*bytes) as u64),
            ));
        }
        if rows.is_empty() {
            line.push_str(" (nothing was written)");
        }
        line
    }
}

/// 追加写入的日志文件，带按大小轮转、单行截断与缓冲写。
///
/// 【为什么两个宿主共用它】轮转策略（上限、份数、检查间隔、命名）是"日志"这件事的
/// 一部分，不是宿主的能力差异。分开写必然分叉 —— 插件此前就完全没有轮转。
///
/// 【为什么改缓冲写】旧实现每行 `file.flush()`，高频打点下是逐行系统调用；实测
/// 40 分钟能写满 3 个 8 MiB 轮转件，把启动现场冲掉。现在累积 64 KiB 或显式
/// `flush_now()` 才落盘：会话头/尾、panic、诊断包导出前必须强制 flush。
pub struct RotatingLog {
    path: PathBuf,
    /// 会话头所需的产品标识与版本号；轮转后重建同形的头时要用。
    product: String,
    version: String,
    /// 策略自证所需的会话信息；轮转后重建同形的头时要用。
    session_id: String,
    verbosity: String,
    source: String,
    file: std::fs::File,
    /// 待落盘字节（会话头/尾也计入，但直接 flush）。
    buffer: Vec<u8>,
    /// 上一次落盘的时刻。缓冲的存活时间从它算起（见 [`FLUSH_MAX_AGE`]）。
    last_flush: std::time::Instant,
    /// 缓冲最长存活多久。发布值是 [`FLUSH_MAX_AGE`]；测试把它缩短。
    flush_after: std::time::Duration,
    bytes_written: u64,
    lines_since_check: u64,
    lines_written: u64,
    rotations: u64,
    max_bytes: u64,
    max_files: usize,
    max_line_chars: usize,
    /// 本次会话的起点（`lines_per_sec` 的分母）。
    session_started: std::time::Instant,
    /// 是否已经报过「日志增长太快」（会话中只报一行）。
    budget_reported: bool,
}

impl RotatingLog {
    /// 打开日志文件（必要时先轮转），并写入会话头。
    ///
    /// 旧签名保留：默认容量/份数/单行上限，且会话头**保持原样**（行格式单测钉死）。
    pub fn open(path: PathBuf, product: &str, version: &str) -> std::io::Result<Self> {
        Self::open_inner(
            path,
            product,
            version,
            MAX_LOG_FILE_BYTES,
            MAX_ROTATED_LOGS,
            DEFAULT_MAX_LINE_CHARS,
            false,
        )
    }

    /// 按 `LogPolicy` 的容量/份数/单行上限打开，并写带策略自证的会话头。
    pub fn open_with_policy(
        path: PathBuf,
        product: &str,
        version: &str,
        max_bytes: u64,
        max_files: usize,
        max_line_chars: usize,
    ) -> std::io::Result<Self> {
        Self::open_inner(
            path,
            product,
            version,
            max_bytes,
            max_files,
            max_line_chars,
            true,
        )
    }

    fn open_inner(
        path: PathBuf,
        product: &str,
        version: &str,
        max_bytes: u64,
        max_files: usize,
        max_line_chars: usize,
        with_policy: bool,
    ) -> std::io::Result<Self> {
        let session_id = crate::log_policy::session_id().to_owned();
        let verbosity = crate::log_policy::current().as_str().to_owned();
        let source = crate::log_policy::source().as_str().to_owned();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("hifishifter.log")
            .to_owned();
        let banner = if with_policy {
            session_banner_with_policy(
                product,
                version,
                &session_id,
                &verbosity,
                &source,
                &file_name,
            )
        } else {
            session_banner(product, version)
        };
        let file = Self::open_with_rotation(&path, &banner, max_bytes, max_files)?;
        // 追加模式下文件可能已接近上限（上次会话遗留）：按真实长度初始化计数，
        // 否则本轮要再写满一个 MAX 才会触发轮转，文件可超出上限近一倍。
        let bytes_written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path,
            product: product.to_string(),
            version: version.to_string(),
            session_id,
            verbosity,
            source,
            file,
            buffer: Vec::with_capacity(FLUSH_THRESHOLD_BYTES),
            last_flush: std::time::Instant::now(),
            flush_after: FLUSH_MAX_AGE,
            bytes_written,
            lines_since_check: 0,
            lines_written: 0,
            rotations: 0,
            max_bytes,
            max_files,
            max_line_chars,
            session_started: std::time::Instant::now(),
            budget_reported: false,
        })
    }

    /// 打开（必要时先轮转）并写入会话头。
    fn open_with_rotation(
        path: &Path,
        banner: &str,
        max_bytes: u64,
        max_files: usize,
    ) -> std::io::Result<std::fs::File> {
        if std::fs::metadata(path)
            .map(|m| m.len() >= max_bytes)
            .unwrap_or(false)
        {
            Self::shift_files(path, max_files);
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let _ = writeln!(file, "{banner}");
        let _ = file.flush();
        Ok(file)
    }

    /// 把历史文件整体后移一位，超出份数的删除。
    fn shift_files(path: &Path, max_files: usize) {
        for index in (1..max_files).rev() {
            let from = rotated_path(path, index);
            if !from.exists() {
                continue;
            }
            let to = rotated_path(path, index + 1);
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::rename(&from, &to);
        }
        if path.exists() {
            let to = rotated_path(path, 1);
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::rename(path, &to);
        }
    }

    /// 写入一行（自动补换行、按字符截断、缓冲写）。轮转检查按
    /// [`ROTATION_CHECK_INTERVAL`] 摊销。
    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let single = log_field(line, self.max_line_chars);
        self.buffer.extend_from_slice(single.as_bytes());
        if !single.ends_with('\n') {
            self.buffer.push(b'\n');
        }
        self.bytes_written += single.len() as u64 + 1;
        self.lines_since_check += 1;
        self.lines_written += 1;
        // 【两道闸：字节数与时间】字节数挡住"刷屏把磁盘打满"，时间挡住"刷屏之后突然
        // 什么都不写了" —— 后者正是挂起的形状（见 `FLUSH_MAX_AGE`）。
        if self.buffer.len() >= FLUSH_THRESHOLD_BYTES
            || self.last_flush.elapsed() >= self.flush_after
        {
            self.flush_now()?;
        }
        // 【日志预算：会话中期就报一次】`lines_per_sec` 进会话尾只能事后回答「这次
        // 会话烧了多少」；而真正需要被看见的是「照这个速度，8 MiB × 3 的轮转还有
        // 几分钟」。超过阈值（默认 50 行/秒）时打一行，并把每条日志的格式化
        // 细节留在「高」档 —— 这一行本身就是「日志被噪声撑爆」的可行动证据。
        if !self.budget_reported && self.lines_written >= 2_000 {
            let elapsed = self.session_started.elapsed().as_secs_f64().max(0.001);
            let rate = self.lines_written as f64 / elapsed;
            if rate > 50.0 {
                self.budget_reported = true;
                let capacity = self.max_bytes.saturating_mul(self.max_files as u64 + 1);
                let minutes = (capacity as f64 / (rate * 96.0)).max(0.0);
                let notice = format!(
                    "[log] this session wrote {} lines in {:.0}s ({rate:.0}/s); at this rate the {:.0} MiB x {} rotation budget lasts about {minutes:.0} min",
                    self.lines_written,
                    elapsed,
                    self.max_bytes as f64 / (1024.0 * 1024.0),
                    self.max_files,
                );
                self.write_line(&notice)?;
            }
        }
        if self.lines_since_check >= ROTATION_CHECK_INTERVAL && self.bytes_written >= self.max_bytes
        {
            self.flush_now()?;
            self.lines_since_check = 0;
            let file_name = self
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("hifishifter.log");
            let banner = session_banner_with_policy(
                &self.product,
                &self.version,
                &self.session_id,
                &self.verbosity,
                &self.source,
                file_name,
            );
            self.file =
                Self::open_with_rotation(&self.path, &banner, self.max_bytes, self.max_files)?;
            // 轮转后是新文件（仅含会话头），同样按真实长度重置计数。
            self.bytes_written = self.file.metadata().map(|m| m.len()).unwrap_or(0);
            self.rotations += 1;
            // 【轮转 = 主日志里那段被移走了】取证环在这里落一次盘，"上次轮转之前
            // 发生了什么"于是仍然可读。
            let _ = write_evidence(&self.path);
        }
        Ok(())
    }

    /// 立刻把缓冲落盘。会话头/尾、panic、诊断包导出、进程退出前必须调用。
    pub fn flush_now(&mut self) -> std::io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        self.file.write_all(&self.buffer)?;
        self.file.flush()?;
        self.buffer.clear();
        self.last_flush = std::time::Instant::now();
        Ok(())
    }

    /// 写一行会话尾并强制落盘（供 `RunEvent::Exit` / `entry_deinit` / panic hook）。
    pub fn write_session_footer(&mut self, reason: &str) -> std::io::Result<()> {
        let elapsed = self.session_started.elapsed().as_secs_f64().max(0.001);
        let footer = session_footer(
            &self.session_id,
            reason,
            self.lines_written,
            self.rotations,
            crate::log_policy::current().as_str(),
            self.bytes_written,
            self.lines_written as f64 / elapsed,
        );
        self.write_line(&footer)?;
        self.flush_now()?;
        // 【会话尾是最后机会】取证环整份落盘，否则主日志一被轮转冲掉，这次会话
        // 的故障上下文就再也没有副本了。
        let _ = write_evidence(&self.path);
        Ok(())
    }

    /// 测试专用：把"缓冲最长存活多久"缩短到毫秒级。
    #[cfg(test)]
    pub fn set_flush_after_for_test(&mut self, after: std::time::Duration) {
        self.flush_after = after;
    }

    /// 当前日志文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 本会话写入的行数（会话尾与诊断包用）。
    pub fn lines_written(&self) -> u64 {
        self.lines_written
    }

    /// 本会话发生的轮转次数。
    pub fn rotations(&self) -> u64 {
        self.rotations
    }
}

impl Drop for RotatingLog {
    fn drop(&mut self) {
        let _ = self.flush_now();
    }
}

#[cfg(test)]
mod tests;

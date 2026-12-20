//! Log file location, line format and session header, shared by the standalone app and the ARA
//! plugin.
//!
//! Design notes: docs/backend/hifishifter-kernel/logfile.md

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Environment variable that overrides the log directory (same name and meaning in both hosts).
pub use crate::app_paths::LOG_DIR_ENV;

pub const MAX_LOG_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_ROTATED_LOGS: usize = 3;
/// Lines written between rotation checks (avoids a `metadata` syscall per line).
pub const ROTATION_CHECK_INTERVAL: u64 = 256;
/// Default per-line limit in characters; overridable via `RotatingLog::open_with_policy`.
pub const DEFAULT_MAX_LINE_CHARS: usize = 4096;
/// Buffered-write threshold: flush to disk once this many bytes accumulate (see `RotatingLog`).
pub const FLUSH_THRESHOLD_BYTES: usize = 64 * 1024;

/// Maximum age of the buffer: flush when it expires regardless of byte count. A byte threshold
/// alone is not enough: a hung process emits no more records, so the last buffered stretch
/// would vanish with it. 2 s is the order of a hang decision plus Windows marking a window
/// "not responding" (see the docs page).
pub const FLUSH_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(2);

/// Timestamp format, with the date: logs span days, rotate and go into diagnostics bundles, and
/// away from the session header a bare time cannot be placed on a day.
pub const TIMESTAMP_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.3f";

/// Platform default log directory; `None` when it cannot be determined (no panic: failing to
/// write logs must not stop the host from starting). Just a forward to
/// [`crate::app_paths::log_dir`]; the per-platform paths are on the docs page. Override with the
/// environment variable `HIFISHIFTER_LOG_DIR`.
pub fn log_dir() -> Option<PathBuf> {
    crate::app_paths::log_dir()
}

/// Session header: version, platform and the start time of this session. The version is the
/// first thing needed when a log arrives afterwards.
pub fn session_banner(product: &str, version: &str) -> String {
    format!(
        "==== {product} v{} ({} {}) log started at {} ====",
        crate::build_info::display_version(version),
        std::env::consts::OS,
        std::env::consts::ARCH,
        now_timestamp()
    )
}

/// Short identifier of this session (8 hex digits): distinguishable within one user directory
/// without lengthening every line. Generated once per process.
pub fn short_session_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seed = NEXT.fetch_add(1, Ordering::Relaxed)
        ^ std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
        ^ (std::process::id() as u64) << 17;
    // One xorshift64* mixing step: only a readable short id, not for security.
    let mixed = seed
        .wrapping_mul(0x2545_F491_4F6C_DD1D)
        .rotate_left(29)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{mixed:08x}")
}

/// Squeezes arbitrary text into a single-line, length-capped log field. Newlines are escaped
/// too: a message with `\n` could forge whole fake log lines (log injection, CWE-117). Both
/// hosts and the policy self-proof line share this implementation.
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

/// Strips the prefix (`[ts] [LVL ] target: `) of a log line that already carries one. The
/// frontend sends its formatted lines back whole and the backend writes them again through the
/// `log` facade, which doubles timestamps, levels and targets (see the docs page). Only the
/// prefix shape `format_record` writes is stripped; everything else is kept verbatim.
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
                // Split on ": ", not ":": the target itself contains `::`. A target has no
                // spaces, so the first ": " is always between target and message.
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

/// `YYYY-MM-DD HH:MM:SS.mmm` (`TIMESTAMP_FORMAT`): shape only, the time is not parsed.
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

/// A target has the `crate::module` shape: no whitespace, only identifier characters and `::`.
fn is_target_tag(text: &str) -> bool {
    !text.is_empty()
        && !text.contains(char::is_whitespace)
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '-' | '.'))
}

/// Session header with policy self-proof (the old `session_banner` keeps the same shape, see its
/// test). The appended `session / verbosity / source / policy / file` section answers the first
/// troubleshooting question: which session and level a stretch of silence belongs to.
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

/// Session footer, written on normal exit and on panic so a truncated log can be told from a
/// finished session. It carries `bytes` and `lines_per_sec`, so `lines_per_sec > 50` is a
/// decidable alarm (see `RotatingLog::write_line`).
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

/// Full line of a `log` record (timestamp, level, target), e.g.
/// `[2026-10-08 14:03:22.417] [INFO ] hifishifter_plugin::ara: ara: clips=2`.
/// The level is padded to 5 columns so lines align.
pub fn format_record(level: log::Level, target: &str, message: &str) -> String {
    format!("[{}] [{:<5}] {target}: {message}", now_timestamp(), level)
}

/// Adds a timestamp to a raw line (stderr output that bypassed the `log` facade). Used by the
/// app's tee thread: third-party output has neither level nor target, only the timestamp can
/// be added.
pub fn stamp(body: &str) -> String {
    format!("[{}] {body}", now_timestamp())
}

pub fn now_timestamp() -> String {
    chrono::Local::now().format(TIMESTAMP_FORMAT).to_string()
}

/// Naming of `hifishifter.log → hifishifter.1.log → … → hifishifter.{MAX}.log`.
///
/// It goes by file name (not directory), so `hifishifter.log` and `plugin-<format>-<host>.log`
/// in one directory rotate independently. Each host chooses its own file name, hence there is
/// no "log file name" constant; `fallback` is used only when the path has no file name.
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

/// Current log file plus historical rotations (current first; existing files only), for the
/// diagnostics bundle export.
pub fn rotated_files(current: &Path) -> Vec<PathBuf> {
    rotated_files_with_limit(current, MAX_ROTATED_LOGS)
}

/// Enumerates rotated files for the policy's history count (High keeps more context).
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

/// Capacity of the evidence ring (entries). A fault's context is usually a few dozen lines;
/// 512 covers it without using memory as a buffer (4 KiB per line ⇒ at worst 2 MiB).
pub const EVIDENCE_CAPACITY: usize = 512;
pub const MAX_EVIDENCE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_ROTATED_EVIDENCE: usize = 1;

static EVIDENCE: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

fn evidence_ring() -> &'static Mutex<VecDeque<String>> {
    EVIDENCE.get_or_init(|| Mutex::new(VecDeque::with_capacity(EVIDENCE_CAPACITY)))
}

/// Records an evidence line (only Error / Warn and events the caller explicitly wants kept).
/// The ring is a fixed-size copy of fault signals, dumped whole on rotation / panic / session
/// footer to `<log name>.evidence.log`; it never waits for "the next log line" to arrive (the
/// process may already be dead). Why it exists: see the docs page.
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

pub fn evidence_lines() -> Vec<String> {
    evidence_ring()
        .lock()
        .map(|ring| ring.iter().cloned().collect())
        .unwrap_or_default()
}

/// Dumps the whole evidence ring to disk (on main-log rotation / panic / session footer). It is
/// rewritten whole each time so "file content = ring content" always holds (no append offset
/// ledger needed; the ring is at most 2 MiB).
pub fn write_evidence(main: &Path) -> std::io::Result<()> {
    let lines = evidence_lines();
    if lines.is_empty() {
        return Ok(());
    }
    let path = evidence_path(main);
    let mut body = String::new();
    let mut bytes = 0_usize;
    // Take from the tail: when the ring is full the oldest lines drop first, also on dump
    // (the most recent matter most).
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
    // Shift older generations back by one (only `MAX_ROTATED_EVIDENCE` are kept).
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

/// Window length of the log-volume self-check (see [`LogVolumeTally`]). Shorter windows make
/// the summary line noise itself; longer ones might never fire in an 84-second session.
pub const VOLUME_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

pub const VOLUME_TOP_MODULES: usize = 3;

/// Maximum number of named modules the volume table tracks (the rest merge into `<other>`).
/// Bounded because a library could use a dynamic string as target; the real capacity is this
/// number + 1 since the `<other>` bucket takes a slot of its own.
pub const VOLUME_MODULE_CAPACITY: usize = 64;

const VOLUME_OVERFLOW: &str = "<other>";

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Accumulates log volume per module and emits one `[log] volume` summary line at each window
/// boundary. The logger feeds it itself (the caller cannot know how often a line is written or
/// truncated); the table size is bounded by the number of modules in the binary. Rationale:
/// see the docs page.
#[derive(Default)]
pub struct LogVolumeTally {
    window_start: Option<std::time::Instant>,
    /// Module (`record.target()`) → bytes written in this window. Keys are `String` because the
    /// target has no `&'static` guarantee; one allocation on first sight, the hot path uses
    /// `get_mut` and builds no key.
    bytes: std::collections::HashMap<String, u64>,
    lines: u64,
    /// Total bytes in this window (= sum of `bytes`, kept separately to avoid summing each time).
    total: u64,
}

impl LogVolumeTally {
    /// Records one line; at a window boundary returns the summary line of the window (else
    /// `None`). `now` is passed in so tests get a deterministic timeline.
    pub fn note(&mut self, module: &str, bytes: usize, now: std::time::Instant) -> Option<String> {
        let start = *self.window_start.get_or_insert(now);
        let bytes = bytes as u64;
        // Hot path allocates nothing: a hit adds via `get_mut`; only the first sight builds a key.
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

    /// Takes the current window's summary line and resets the counts.
    fn take_summary(&mut self, elapsed: std::time::Duration) -> String {
        // Normalize per minute: the window length is not constant (it stretches when logging
        // stops), so absolute numbers would make a stretched window look quieter.
        let seconds = elapsed.as_secs_f64().max(1.0);
        let per_minute = |bytes: u64| (bytes as f64) * 60.0 / seconds;
        let mut rows: Vec<(String, u64)> = self.bytes.drain().collect();
        // Ties sort by name so two runs are comparable (`HashMap` iteration order is unstable).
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

/// Append-only log file with size rotation, per-line truncation and buffered writes.
///
/// Both hosts share it (rotation policy is part of logging, not a host capability). Writes are
/// buffered up to 64 KiB or an explicit `flush_now()`: session header/footer, panic and
/// diagnostics-bundle export must force a flush. Rationale: see the docs page.
pub struct RotatingLog {
    path: PathBuf,
    /// Product identity and version for the session header (reused after rotation).
    product: String,
    version: String,
    /// Session info for the policy self-proof; reused to rebuild the header after rotation.
    session_id: String,
    verbosity: String,
    source: String,
    file: std::fs::File,
    /// Bytes pending write (header/footer count too but flush directly).
    buffer: Vec<u8>,
    /// Time of the last flush; the buffer's age counts from it (see [`FLUSH_MAX_AGE`]).
    last_flush: std::time::Instant,
    /// Maximum buffer age. Release value is [`FLUSH_MAX_AGE`]; tests shorten it.
    flush_after: std::time::Duration,
    bytes_written: u64,
    lines_since_check: u64,
    lines_written: u64,
    rotations: u64,
    max_bytes: u64,
    max_files: usize,
    max_line_chars: usize,
    session_started: std::time::Instant,
    /// Whether "log growing too fast" was already reported (one line per session).
    budget_reported: bool,
}

impl RotatingLog {
    /// Opens the log file (rotating first if needed) and writes the session header. Old
    /// signature kept: default capacity / count / line limit and an unchanged header (pinned by
    /// the line-format test).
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

    /// Opens with the `LogPolicy` capacity / count / line limit; header carries policy self-proof.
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
        // In append mode the file may already be near the limit (left by the last session):
        // initialize the count from the real length, or the file could exceed the limit by
        // almost 2x before rotating.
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

    /// Writes one line (adds the newline, truncates by characters, buffers). Rotation checks are
    /// amortized by [`ROTATION_CHECK_INTERVAL`].
    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let single = log_field(line, self.max_line_chars);
        self.buffer.extend_from_slice(single.as_bytes());
        if !single.ends_with('\n') {
            self.buffer.push(b'\n');
        }
        self.bytes_written += single.len() as u64 + 1;
        self.lines_since_check += 1;
        self.lines_written += 1;
        // Two gates, bytes and time: bytes stop a flood filling the disk, time stops "flood then
        // suddenly silent", which is the shape of a hang (see `FLUSH_MAX_AGE`).
        if self.buffer.len() >= FLUSH_THRESHOLD_BYTES
            || self.last_flush.elapsed() >= self.flush_after
        {
            self.flush_now()?;
        }
        // Log budget, reported once mid-session: `lines_per_sec` in the footer only answers
        // afterwards. Above the threshold (50 lines/s by default) print one line; per-log
        // formatting detail stays at High. That line is actionable evidence of log flooding.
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
            // After rotation the file is new (header only); reset the count from its real length.
            self.bytes_written = self.file.metadata().map(|m| m.len()).unwrap_or(0);
            self.rotations += 1;
            // Rotation moves that stretch out of the main log: dump the evidence ring here so
            // what happened before the last rotation stays readable.
            let _ = write_evidence(&self.path);
        }
        Ok(())
    }

    /// Flushes the buffer now. Must be called before session header/footer, panic, diagnostics
    /// export and process exit.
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

    /// Writes a session footer and forces a flush (`RunEvent::Exit` / `entry_deinit` / panic hook).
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
        // Last chance: dump the whole evidence ring, or once rotation flushes the main log this
        // session's fault context has no copy left.
        let _ = write_evidence(&self.path);
        Ok(())
    }

    #[cfg(test)]
    pub fn set_flush_after_for_test(&mut self, after: std::time::Duration) {
        self.flush_after = after;
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn lines_written(&self) -> u64 {
        self.lines_written
    }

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

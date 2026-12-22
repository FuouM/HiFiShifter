//! Global logging infrastructure: the `log` facade, a non-blocking queue and the stderr tee.
//!
//! Directory, line format, session header and rotation live in [`hifishifter_kernel::logfile`].
//!
//! Design notes: docs/backend/src-tauri/logging.md

use hifishifter_kernel::sync::MutexExt;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once, OnceLock};

use hifishifter_kernel::log_policy::{self, LogPolicy};
use hifishifter_kernel::logfile::{self, RotatingLog};

/// App log file name; deliberately different from the plugin's `plugin.log` (same directory).
const LOG_FILE_NAME: &str = "hifishifter.log";

/// stderr pipe buffer (bytes), so dense output (ORT init) cannot block the main thread before
/// the tee thread starts. Unix `pipe(2)` buffering is kernel managed and needs no parameter.
#[cfg(windows)]
const PIPE_BUFFER_BYTES: usize = 1024 * 1024;

static LOG_FILE_PATH: OnceLock<PathBuf> = OnceLock::new();
/// Writer of the tee thread; diagnostic export, session tail and panic must be able to flush it.
static TEE_WRITER: OnceLock<Arc<Mutex<Option<RotatingLog>>>> = OnceLock::new();
/// Logging may be initialised only once (see [`init_logging`]).
static INIT: Once = Once::new();

fn tee_writer() -> &'static Arc<Mutex<Option<RotatingLog>>> {
    TEE_WRITER.get_or_init(|| Arc::new(Mutex::new(None)))
}

// ── Non-blocking log queue ──────────────────────────────────────────
//
// This process's own log lines only enter an in-memory queue (never blocking); the
// `log-writer` thread moves them to the file. When full, the oldest line is dropped.
// Writing stderr directly would block every logging thread once the pipe fills.
const LOG_QUEUE_LINES: usize = 20_000;

struct LogQueue {
    lines: Mutex<VecDeque<String>>,
    ready: Condvar,
    /// Lines dropped because the queue was full (summarised in one line at the next drain).
    dropped: AtomicU64,
}

fn log_queue() -> &'static Arc<LogQueue> {
    static QUEUE: OnceLock<Arc<LogQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        Arc::new(LogQueue {
            lines: Mutex::new(VecDeque::with_capacity(1024)),
            ready: Condvar::new(),
            dropped: AtomicU64::new(0),
        })
    })
}

/// Pushes one line into the queue. Never blocks, fails or panics.
fn push_line(line: String) {
    let queue = log_queue();
    let mut lines = queue.lines.lock_or_recover();
    if lines.len() >= LOG_QUEUE_LINES {
        lines.pop_front();
        queue.dropped.fetch_add(1, Ordering::Relaxed);
    }
    lines.push_back(line);
    drop(lines);
    queue.ready.notify_one();
}

/// Takes all lines currently in the queue (holding no file lock).
fn take_pending() -> Vec<String> {
    let queue = log_queue();
    let mut lines = queue.lines.lock_or_recover();
    let dropped = queue.dropped.swap(0, Ordering::Relaxed);
    let mut out = Vec::with_capacity(lines.len() + 1);
    if dropped > 0 {
        out.push(format!(
            "[WARN ] backend_lib::logging: {dropped} log line(s) were dropped because the writer could not keep up"
        ));
    }
    out.extend(lines.drain(..));
    out
}

/// Hands the queued lines to the writer. Returns `false` when the writer is not ready yet.
///
/// Do not reorder: confirm the writer first, then take the queue, or startup lines are lost.
/// Lock order: writer, then queue (`push_line` only takes the queue lock).
fn write_pending() -> bool {
    let mut guard = tee_writer().lock_or_recover();
    let Some(writer) = guard.as_mut() else {
        return false;
    };
    for line in take_pending() {
        // A failed line must not end the drain thread; the queue would grow and drop lines.
        let _ = writer.write_line(&line);
    }
    true
}

/// Drain thread: writes queued lines into the log file.
fn writer_loop() {
    loop {
        {
            let queue = log_queue();
            let lines = queue.lines.lock_or_recover();
            if lines.is_empty() {
                let _ = queue
                    .ready
                    .wait_timeout(lines, std::time::Duration::from_millis(200));
            }
        }
        if !write_pending() {
            // File not open yet (tee starting): yield briefly and retry, never drop the queue.
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Best-effort flush: gives up at once when the writer is held, never waits. Used by the
/// hang dump, where blocking on the writer mutex is the last thing to do.
pub fn try_flush_logs() {
    if let Ok(mut guard) = tee_writer().try_lock() {
        if let Some(writer) = guard.as_mut() {
            let _ = writer.flush_now();
        }
    }
}

/// Queue health reading: `(queued lines, lines dropped because the queue was full)`.
/// The hang dump copies it to tell a log backlog from a business-code deadlock.
pub fn queue_stats() -> (usize, u64) {
    let queue = log_queue();
    let depth = queue
        .lines
        .lock()
        .map(|lines| lines.len())
        .unwrap_or_default();
    (depth, queue.dropped.load(Ordering::Relaxed))
}

/// Forces pending lines and the tee buffer to disk (diagnostic export, exit, before panic).
pub fn flush_logs() -> std::io::Result<()> {
    // The only place on the log path that can still block; set a beacon so a hang dump can
    // tell business code from log flushing.
    crate::diagnostics::main_thread_beat::mark_stage(
        crate::diagnostics::main_thread_beat::STAGE_LOG_FLUSH,
    );
    // Move the queue into the writer first, then flush, or the last lines stay queued.
    let _ = write_pending();
    let mut guard = tee_writer().lock_or_recover();
    match guard.as_mut() {
        Some(writer) => writer.flush_now(),
        None => Ok(()),
    }
}

/// Writes the session tail (shared by `RunEvent::Exit` and the panic hook).
pub fn write_session_footer(reason: &str) {
    if !log_policy::file_enabled() {
        return;
    }
    if let Ok(mut guard) = tee_writer().lock() {
        if let Some(writer) = guard.as_mut() {
            let _ = writer.write_session_footer(reason);
        }
    }
}

/// Current log file path (`None` when file logging is off).
pub fn log_file() -> Option<&'static Path> {
    LOG_FILE_PATH.get().map(|p| p.as_path())
}

/// Current log directory (`None` when file logging is off).
pub fn log_dir() -> Option<&'static Path> {
    LOG_FILE_PATH.get().and_then(|p| p.parent()).map(Path::new)
}

/// Current log file and its rotations (current first; existing files only), for diagnostic export.
pub fn log_files() -> Vec<PathBuf> {
    LOG_FILE_PATH
        .get()
        .map(|current| {
            let policy = log_policy::policy();
            hifishifter_kernel::logfile::rotated_files_with_limit(current, policy.max_files)
        })
        .unwrap_or_default()
}

/// Log file listing and disk usage (shared by the help menu status line and diagnostics).
pub fn log_file_stats() -> (Vec<(String, u64, String)>, u64) {
    let mut files = Vec::new();
    let mut total = 0_u64;
    for path in log_files() {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let modified = meta
            .modified()
            .ok()
            .map(|time| {
                let dt: chrono::DateTime<chrono::Local> = time.into();
                dt.format(logfile::TIMESTAMP_FORMAT).to_string()
            })
            .unwrap_or_default();
        total = total.saturating_add(meta.len());
        files.push((name.to_owned(), meta.len(), modified));
    }
    (files, total)
}

/// Parse result of the `--log-file` argument.
pub enum LogFileChoice {
    /// `--log-file=-`: file logging explicitly disabled.
    Disabled,
    /// No `--log-file`: write to the platform default log directory.
    Default,
    /// `--log-file=<path>`: write to that path.
    Explicit(PathBuf),
}

/// Parses `--log-file <path>` / `--log-file=<path>` from the process arguments.
pub fn choice_from_args(args: &[String]) -> LogFileChoice {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(path) = arg.strip_prefix("--log-file=") {
            if path.is_empty() || path == "-" {
                return LogFileChoice::Disabled;
            }
            return LogFileChoice::Explicit(std::path::PathBuf::from(path));
        }
        if arg == "--log-file" {
            return match iter.next() {
                Some(path) if !path.is_empty() && path != "-" => {
                    LogFileChoice::Explicit(std::path::PathBuf::from(path))
                }
                _ => LogFileChoice::Disabled,
            };
        }
    }
    LogFileChoice::Default
}

/// Initialises logging: load the user's tier first, then install the stderr logger and panic
/// hook, and start the stderr-to-file tee thread according to `choice`.
///
/// `load_initial` must come first, and the Off tier must not `dup2`; see the design notes.
pub fn init_logging(choice: LogFileChoice, args: &[String]) {
    // Idempotence must live here: `main.rs` and `run()` (via `platform::logging::init`) both
    // initialise logging, and a double init duplicates the tee and every line.
    INIT.call_once(move || init_logging_once(choice, args));
}

fn init_logging_once(choice: LogFileChoice, args: &[String]) {
    let policy = log_policy::load_initial(args);
    install_stderr_logger();
    install_panic_hook();

    if !policy.file_enabled {
        // Off: no log directory, no file opened/appended, no tee. Existing files are kept
        // but not one byte is added.
        return;
    }

    let log_path = match choice {
        // `--log-file=-`: the user disabled file logging explicitly; return silently.
        LogFileChoice::Disabled => return,
        LogFileChoice::Explicit(path) => Some(path),
        LogFileChoice::Default => default_log_file_path(),
    };
    let Some(log_path) = log_path else {
        log_policy::mark_unhealthy("default log dir unresolved");
        return;
    };

    if let Some(parent) = log_path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            log_policy::mark_unhealthy(&format!("create log dir failed: {error}"));
        }
    }
    let _ = LOG_FILE_PATH.set(log_path.clone());

    // The drain thread must run before the tee opens the file: earlier lines queue up and
    // `write_pending` retries until the writer is ready, so no line is lost.
    if let Err(error) = std::thread::Builder::new()
        .name("log-writer".to_string())
        .spawn(writer_loop)
    {
        log_policy::mark_unhealthy(&format!("log writer not started: {error}"));
    }

    if spawn_stderr_tee(log_path.clone(), policy.clone()) {
        log::info!(
            "HiFiShifter v{} ({} {}) starting; session={} verbosity={} source={} log file: {}",
            crate::build_info::display_version(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            log_policy::session_id(),
            policy.verbosity.as_str(),
            log_policy::source().as_str(),
            log_path.display()
        );
    } else {
        let reason = format!("failed to open log file: {}", log_path.display());
        log_policy::mark_unhealthy(&reason);
        log::warn!("{reason}, continuing console-only");
    }
}

/// Platform default log directory (same convention as Tauri `app_log_dir`).
///
/// Forwarded to the kernel so the plugin logs into the same directory; the environment
/// variable `HIFISHIFTER_LOG_DIR` overrides it in both hosts.
fn default_log_dir() -> Option<PathBuf> {
    hifishifter_kernel::logfile::log_dir()
}

fn default_log_file_path() -> Option<PathBuf> {
    Some(default_log_dir()?.join(LOG_FILE_NAME))
}

// ── stderr logger of the log facade ─────────────────────────────────

struct StderrLogger;

/// Info-level logs of some third-party crates are too noisy (symphonia's MP3 demuxer prints
/// "using xing header for duration" on every parse, hundreds per session): drop their
/// records below Warn by target prefix and keep Warn and above.
const DEMOTED_TARGETS: &[(&str, log::LevelFilter)] = &[("symphonia", log::LevelFilter::Warn)];

fn is_demoted(target: &str, level: log::Level) -> bool {
    DEMOTED_TARGETS.iter().any(|(prefix, min_level)| {
        target.starts_with(prefix) && level_filter_of(level) > *min_level
    })
}

/// Log volume self-check (see [`hifishifter_kernel::logfile::LogVolumeTally`]). Each host
/// keeps its own counter: two processes, two files.
fn volume_tally() -> &'static Mutex<hifishifter_kernel::logfile::LogVolumeTally> {
    static TALLY: OnceLock<Mutex<hifishifter_kernel::logfile::LogVolumeTally>> = OnceLock::new();
    TALLY.get_or_init(|| Mutex::new(hifishifter_kernel::logfile::LogVolumeTally::default()))
}

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) || !log_policy::file_enabled() {
            return;
        }
        if is_demoted(record.metadata().target(), record.level()) {
            return;
        }
        // Not written to stderr: a full pipe would block the caller (the main thread
        // included). Lines go through the queue ([`push_line`], never blocking); the on-disk
        // shape is still the kernel's `format_record`.
        let line = hifishifter_kernel::logfile::format_record(
            record.level(),
            record.target(),
            &record.args().to_string(),
        );
        // Volume self-check: tally every line; a `[log] volume` summary is added per window.
        let volume = volume_tally().lock_or_recover().note(
            record.target(),
            line.len(),
            std::time::Instant::now(),
        );
        push_line(line);
        if let Some(summary) = volume {
            push_line(hifishifter_kernel::logfile::format_record(
                log::Level::Info,
                "hifishifter::log_volume",
                &summary,
            ));
        }
    }

    fn flush(&self) {
        // `flush()` means "land what I just wrote", which now sits in the queue: drain it
        // instead of flushing stderr.
        let _ = flush_logs();
    }
}

/// Installs the stderr logger; the level comes from the kernel policy, its only source of truth.
fn install_stderr_logger() {
    // Levels are set by `log_policy::load_initial` / `apply` (this module never touches
    // `set_max_level`); only the facade implementation is installed here.
    let _ = log::set_boxed_logger(Box::new(StderrLogger));
}

// ── panic hook ──────────────────────────────────────────────────────

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let location = info.location().map(|l| l.to_string()).unwrap_or_default();
        let payload = panic_payload_as_str(info.payload());
        let backtrace = std::backtrace::Backtrace::force_capture();
        log::error!("PANIC: thread '{thread_name}' panicked at {location}: {payload}\n{backtrace}");
        // Under `panic = "abort"` the process aborts once the hook returns; wait briefly so the
        // tee thread lands the error line above. Flush before waiting after a buffered write.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let _ = flush_logs();
        write_session_footer("panic");
    }));
}

fn panic_payload_as_str(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

// ── Throttled logging (implementation lives in the kernel) ───────────────────
//
// Used by the `log_warn_limited!` / `log_error_limited!` macros in lib.rs: one call site
// emits at most one line per window. Both sides share one throttle state in
// `hifishifter-kernel::log_limiter`; this file only forwards.
pub use hifishifter_kernel::log_limiter::emit_limited;

/// Maps a `log::Level` to the matching `LevelFilter`.
fn level_filter_of(level: log::Level) -> log::LevelFilter {
    match level {
        log::Level::Error => log::LevelFilter::Error,
        log::Level::Warn => log::LevelFilter::Warn,
        log::Level::Info => log::LevelFilter::Info,
        log::Level::Debug => log::LevelFilter::Debug,
        log::Level::Trace => log::LevelFilter::Trace,
    }
}

// ── stderr to log file tee ──────────────────────────────────────────

/// Wraps the original stderr as the echo sink; returns `None` unless it is a real console
/// (a pipe nobody reads would stall the tee thread; see the design notes).
#[cfg(windows)]
fn console_sink(saved_fd: i32) -> Option<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    if unsafe { libc::isatty(saved_fd) } != 1 {
        unsafe { libc::close(saved_fd) };
        return None;
    }
    let handle = unsafe { libc::get_osfhandle(saved_fd) };
    if handle == -1 {
        unsafe { libc::close(saved_fd) };
        return None;
    }
    Some(unsafe { std::fs::File::from_raw_handle(handle as *mut _) })
}

/// See the Windows version.
#[cfg(unix)]
fn console_sink(saved_fd: i32) -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    if unsafe { libc::isatty(saved_fd) } != 1 {
        unsafe { libc::close(saved_fd) };
        return None;
    }
    Some(unsafe { std::fs::File::from_raw_fd(saved_fd) })
}

/// Redirects stderr into a pipe and starts the tee thread; returns whether it started.
#[cfg(windows)]
fn spawn_stderr_tee(log_path: PathBuf, policy: LogPolicy) -> bool {
    use std::os::windows::io::FromRawHandle;

    // Save the original stderr so the tee thread can still echo to console.
    let saved = unsafe { libc::dup(2) };
    if saved < 0 {
        return false;
    }

    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr(), PIPE_BUFFER_BYTES as _, libc::O_BINARY) } != 0 {
        unsafe { libc::close(saved) };
        return false;
    }

    // Replace fd 2 with the pipe's write end.
    unsafe {
        libc::dup2(fds[1], 2);
        libc::close(fds[1]);
    }

    let read_handle = unsafe { libc::get_osfhandle(fds[0]) };
    // Only an unusable read end is fatal; an unavailable console just means "no echo".
    if read_handle == -1 {
        return false;
    }

    let reader = unsafe { std::fs::File::from_raw_handle(read_handle as *mut _) };
    let console = console_sink(saved);
    std::thread::Builder::new()
        .name("stderr-log-tee".to_string())
        .spawn(move || tee_loop(BufReader::new(reader), console, log_path, policy))
        .is_ok()
}

/// Redirects stderr into a pipe and starts the tee thread; returns whether it started.
#[cfg(unix)]
fn spawn_stderr_tee(log_path: PathBuf, policy: LogPolicy) -> bool {
    use std::os::fd::FromRawFd;

    // Save the original stderr so the tee thread can still echo to console.
    let saved = unsafe { libc::dup(2) };
    if saved < 0 {
        return false;
    }

    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        unsafe { libc::close(saved) };
        return false;
    }

    unsafe {
        libc::dup2(fds[1], 2);
        libc::close(fds[1]);
    }

    let reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let console = console_sink(saved);
    std::thread::Builder::new()
        .name("stderr-log-tee".to_string())
        .spawn(move || tee_loop(BufReader::new(reader), console, log_path, policy))
        .is_ok()
}

/// Reads the stderr pipe line by line, timestamps each line, writes it to the log file and
/// echoes it to the console. The timestamp is added here because third-party lines have no
/// level or target.
fn tee_loop(
    mut reader: BufReader<std::fs::File>,
    mut console: Option<std::fs::File>,
    log_path: PathBuf,
    policy: LogPolicy,
) {
    let writer = match RotatingLog::open_with_policy(
        log_path,
        "HiFiShifter",
        crate::build_info::version(),
        policy.max_file_bytes,
        policy.max_files,
        policy.max_single_line_chars,
    ) {
        Ok(writer) => writer,
        Err(error) => {
            log_policy::mark_unhealthy(&format!("open log file failed: {error}"));
            return;
        }
    };
    // The process-level sink owns the writer so export / session tail / panic can flush it.
    *tee_writer().lock_or_recover() = Some(writer);

    // Read bytes and decode leniently: one invalid UTF-8 byte must not end the tee, or the
    // pipe loses its reader and every logging thread eventually blocks forever.
    let mut raw = Vec::with_capacity(4096);
    let mut since_flush = std::time::Instant::now();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) => break,
            Ok(_) => {
                // Switched to Off at runtime: no file, no echo, but keep draining the pipe or
                // third-party stderr blocks the host (R2).
                if !log_policy::file_enabled() {
                    continue;
                }
                let text = String::from_utf8_lossy(&raw);
                let body = text.trim_end_matches(['\n', '\r']);
                let stamped = logfile::stamp(body);
                let failed = {
                    let mut guard = tee_writer().lock_or_recover();
                    match guard.as_mut() {
                        Some(writer) => writer.write_line(&stamped).is_err(),
                        None => true,
                    }
                };
                if failed {
                    // Never break: leaving would orphan the pipe. Drop the line, note one
                    // unhealthy event and keep draining.
                    log_policy::mark_unhealthy("writing to the log file failed");
                    continue;
                }
                // Low/medium tiers echo only Warn/Error lines, high echoes all (also raw stderr).
                let echo = policy.verbosity != log_policy::LogVerbosity::Low
                    || body.starts_with("[WARN ]")
                    || body.starts_with("[ERROR]");
                // Echo only to a real console (see [`console_sink`]): a blocking external write
                // must never stall the tee thread.
                if echo {
                    if let Some(console) = console.as_mut() {
                        let _ = console.write_all(stamped.as_bytes());
                        let _ = console.write_all(b"\n");
                        let _ = console.flush();
                    }
                }
                // 200 ms fallback: low-traffic sessions must not keep the last lines buffered.
                if since_flush.elapsed() >= std::time::Duration::from_millis(200) {
                    if flush_logs().is_err() {
                        log_policy::mark_unhealthy("flushing the log file failed");
                    }
                    since_flush = std::time::Instant::now();
                }
            }
            // An interrupted read is not an error; keep reading. Other errors mean the pipe
            // itself is broken, and exiting is then correct (and the only option).
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    write_session_footer("stderr-tee-exit");
    // Release the writer (Drop flushes); later diagnostic export only reads files on disk.
    *tee_writer().lock_or_recover() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_disables_file_and_tee() {
        let policy = log_policy::LogVerbosity::Off.policy();
        assert!(!policy.file_enabled);
        assert!(!policy.stderr_tee);
        assert!(!policy.host_sink);
        assert_eq!(policy.level_filter, log::LevelFilter::Off);
    }

    /// The queue must be bounded and drop the oldest lines (pre-stall lines are the evidence).
    #[test]
    fn the_queue_is_bounded_and_drops_the_oldest_lines() {
        // The queue is process-wide: clear it first so the assertions are stable.
        let _ = take_pending();
        for index in 0..(LOG_QUEUE_LINES + 5) {
            push_line(format!("line {index}"));
        }
        let (depth, dropped) = queue_stats();
        assert!(depth <= LOG_QUEUE_LINES, "队列必须封顶，实际 {depth}");
        assert_eq!(dropped, 5, "超出的行必须被计成丢弃");
        let pending = take_pending();
        assert!(
            pending.iter().any(|line| line == "line 5"),
            "最旧的行被挤掉之后，紧邻的那一行必须还在"
        );
        assert!(
            !pending.iter().any(|line| line == "line 0"),
            "被丢弃的必须是最旧的行"
        );
        assert!(
            pending[0].contains("5 log line(s) were dropped"),
            "丢弃必须在下一行里留下汇总，否则现场会以为一行都没丢"
        );
        // After draining the queue must be empty and the drop counter zero, or lines repeat.
        assert!(take_pending().is_empty());
        assert_eq!(queue_stats(), (0, 0));
        // One test for both assertions: the queue is a process-wide singleton (parallel tests).
    }

    #[test]
    fn third_party_info_is_demoted() {
        // symphonia info/debug is dropped
        assert!(is_demoted(
            "symphonia_bundle_mp3::demuxer",
            log::Level::Info
        ));
        assert!(is_demoted("symphonia_core::io", log::Level::Debug));
        // symphonia warn/error is kept
        assert!(!is_demoted(
            "symphonia_bundle_mp3::demuxer",
            log::Level::Warn
        ));
        assert!(!is_demoted(
            "symphonia_bundle_mp3::demuxer",
            log::Level::Error
        ));
        // other targets are unaffected
        assert!(!is_demoted("audio_engine", log::Level::Info));
        assert!(!is_demoted("symphonicax::noisy", log::Level::Info)); // prefix does not match
    }
}

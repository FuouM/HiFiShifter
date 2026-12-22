//! The single file-log implementation of the plugin, shared by VST3, CLAP and every later format.
//!
//! File name `plugin-<format>-<host>.log` (see `plugin_log_name`); the format comes from
//! [`crate::log_tag`]. Override order: `HIFISHIFTER_PLUGIN_LOG` (exact file path) >
//! `HIFISHIFTER_LOG_DIR` (a directory, same meaning as in the App) > platform default.
//!
//! Design notes: docs/backend/hifishifter-plugin/diagnostics.md

// Every lock in this module is logger state, reached from `FileLogger::log`. It must
// not report slow waits: plugin-core's `lock_or_recover` logs a waited-too-long line
// while still holding the guard, and that line re-enters `FileLogger::log` and locks
// the same mutex on the same thread -- a self-deadlock under contention. The kernel
// helper recovers poison without reporting.
use hifishifter_kernel::log_policy::{self, LogPolicy};
use hifishifter_kernel::logfile::{self, RotatingLog};
use hifishifter_kernel::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};

/// Host log backend signature: hands one already formatted line to the host's own log panel.
/// Uses `log::Level`, not CLAP severity constants (a CLAP detail); the shell maps in its sink.
pub type HostLogSink = fn(log::Level, &str);

/// Whether the host has started an ARA handshake for this format. Registered by the shell on any
/// ARA discovery path (ARA SDK 2.3 entry-level factory query or instance-level extension query)
/// so the diagnostic bundle and session log report it truthfully.
static ARA_FACTORY_QUERIED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Registers "the host started an ARA handshake" (called by the shell, once per process). The
/// `factory_queried` name keeps the JSON field `factoryQueriedByHost`; the meaning now covers any
/// discovery path.
pub fn note_ara_factory_queried() {
    ARA_FACTORY_QUERIED.store(true, std::sync::atomic::Ordering::Release);
}

pub fn ara_discovery_json() -> serde_json::Value {
    let active = ARA_FACTORY_QUERIED.load(std::sync::atomic::Ordering::Acquire);
    serde_json::json!({
        // Historical key name: now "any ARA discovery path fired".
        "factoryQueriedByHost": active,
        "araActive": active,
        "format": crate::log_tag(),
        "note": if active {
            "the host started an ARA handshake for this plug-in format"
        } else {
            "no ARA handshake was started for this plug-in format; the plug-in runs in Capture mode unless the host uses a different discovery path"
        },
    })
}

/// Host log backend registered by the format shell (optional). A `OnceLock`, not an overridable
/// pointer: `log::set_logger` succeeds once per process and a second instance must not redirect
/// the first one's diagnostics.
static HOST_SINK: OnceLock<HostLogSink> = OnceLock::new();

/// Registers the host log backend; repeats are ignored (first wins). The file log is unaffected.
pub fn set_host_sink(sink: HostLogSink) {
    let _ = HOST_SINK.set(sink);
}

fn product() -> String {
    crate::log_product()
}

static INIT: Once = Once::new();
static LOGGER: FileLogger = FileLogger;
/// Final log path. The host name is known only at `setActive` while logging must work at DLL
/// init, so this is mutable: set once for "unknown host", rewritten when the name arrives.
static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static HOST_NAME: Mutex<Option<String>> = Mutex::new(None);
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Buffered lines after which we stop waiting for the host name and write
/// `plugin-<format>-unknown.log`.
const MAX_PENDING_LINES: usize = 512;
/// Grace period after the logger is installed before writing to unknown (a quiet pure-VST3
/// session may never fill the buffer or learn the host name).
const HOST_NAME_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
static STARTED: OnceLock<std::time::Instant> = OnceLock::new();
/// Persistent rotating writer; poison is recovered (`into_inner`) so logging never panics the
/// host.
static WRITER: Mutex<Option<RotatingLog>> = Mutex::new(None);

/// Log volume self-check (see [`logfile::LogVolumeTally`]); kept in the logger because the volume
/// is known only when a line is really written (see the design notes).
fn volume_tally() -> &'static Mutex<logfile::LogVolumeTally> {
    static TALLY: OnceLock<Mutex<logfile::LogVolumeTally>> = OnceLock::new();
    TALLY.get_or_init(|| Mutex::new(logfile::LogVolumeTally::default()))
}

struct FileLogger;

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        // Follow the configured maximum; a hard-coded Info would silently downgrade
        // `HIFISHIFTER_LOG=debug`.
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) || !log_policy::file_enabled() {
            return;
        }
        let policy = log_policy::policy();
        let message = logfile::log_field(&record.args().to_string(), policy.detail_cap_chars);
        let line = logfile::format_record(record.level(), record.target(), &message);
        // The only write point of the evidence ring: Error / Warn only (fixed size; Info would
        // crowd out real fault signals, see `logfile::record_evidence`).
        logfile::record_evidence(record.level(), &line);
        // Volume self-check: noted per line; a crossed window returns a `[log] volume` summary.
        let volume = volume_tally().lock_or_recover().note(
            record.target(),
            line.len(),
            std::time::Instant::now(),
        );
        if policy.host_sink {
            if let Some(sink) = HOST_SINK.get() {
                sink(record.level(), &line);
            }
        }
        let mut guard = WRITER.lock_or_recover();
        if guard.is_none() {
            // Buffer full or grace period over: write to unknown, a imperfect file name beats lost
            // logs.
            let timed_out = STARTED
                .get()
                .is_some_and(|started| started.elapsed() >= HOST_NAME_GRACE);
            // An explicit path is never buffered: the person who set it wants that file.
            let explicit = has_explicit_override();
            // Order matters: enqueue only when we really buffer (enqueue-then-write duplicated a
            // line through `drain_pending_into`). GUI freeze diagnostics (`[gui] ` prefix, matched
            // with `starts_with`, not `contains`) bypass the buffer because a freeze happens before
            // the writer settles; see the design notes.
            let urgent = message.starts_with("[gui] ");
            if !timed_out && !explicit && !urgent {
                let mut pending = PENDING.lock_or_recover();
                if pending.len() < MAX_PENDING_LINES {
                    // Destination undecided (no host name yet, grace not over): buffer, do not
                    // create `plugin-<format>-unknown.log` early.
                    pending.push(line.clone());
                    return;
                }
            }
            match open_writer_with_policy(&policy) {
                Ok(mut writer) => {
                    drain_pending_into(&mut writer);
                    *guard = Some(writer);
                }
                Err(error) => {
                    eprintln!("hifishifter: plugin log unavailable: {error}");
                    return;
                }
            }
        }
        if let Some(writer) = guard.as_mut() {
            if writer.write_line(&line).is_err() {
                log_policy::mark_unhealthy("plugin log write failed");
            }
            // The summary takes the same write path: it must be in the same file as the lines it
            // counts.
            if let Some(summary) = volume {
                let _ = writer.write_line(&logfile::format_record(
                    log::Level::Info,
                    "hifishifter::log_volume",
                    &summary,
                ));
            }
        }
    }

    fn flush(&self) {
        flush_writer();
    }
}

/// Exact file destination (`HIFISHIFTER_PLUGIN_LOG`, for probes): fully fixed, no per-format/host
/// file split. Only it disables buffering; `HIFISHIFTER_LOG_DIR` merely moves the directory.
fn explicit_file() -> Option<PathBuf> {
    std::env::var_os("HIFISHIFTER_PLUGIN_LOG")
        .map(|raw| raw.to_string_lossy().trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
}

/// Log directory override (`HIFISHIFTER_LOG_DIR`, same meaning as in the App). Changes only the
/// directory; the file name is still format plus host name, or the rename in
/// `note_host_application` would be swallowed.
fn log_dir_override() -> Option<PathBuf> {
    std::env::var_os("HIFISHIFTER_LOG_DIR")
        .map(|raw| raw.to_string_lossy().trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
}

fn has_explicit_override() -> bool {
    explicit_file().is_some()
}

/// The log file path that should be used now; not cached because it must be renamed once when the
/// host name arrives (see `note_host_application`).
fn log_path() -> PathBuf {
    if let Some(path) = explicit_file() {
        return path;
    }
    let host = HOST_NAME.lock_or_recover().clone();
    let file = hifishifter_plugin_core::plugin_log_name::log_file_name(
        Some(crate::log_tag()),
        host.as_deref(),
    );
    let dir = log_dir_override().unwrap_or_else(default_log_dir);
    dir.join(file)
}

/// Opens a writer for the current path and policy (the session header is written by
/// `RotatingLog::open_with_policy`).
fn open_writer_with_policy(policy: &LogPolicy) -> Result<RotatingLog, String> {
    if !policy.file_enabled {
        return Err("log verbosity is off".into());
    }
    let path = log_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let writer = RotatingLog::open_with_policy(
        path,
        &product(),
        crate::VERSION,
        policy.max_file_bytes,
        policy.max_files,
        policy.max_single_line_chars,
    )
    .map_err(|e| e.to_string())?;
    *LOG_PATH.lock_or_recover() = Some(writer.path().to_path_buf());
    Ok(writer)
}

pub fn flush_writer_for_diagnostics() {
    flush_writer();
}

/// Best-effort flush without waiting, for side threads such as the watchdog. `try_lock`: the
/// observed thread may be stuck inside `FileLogger::log` holding `WRITER`, and a `lock` would take
/// the only watchdog thread down too; the 2 s age gate (`logfile::FLUSH_MAX_AGE`) covers a miss.
pub fn flush_writer_soon() {
    if !log_policy::file_enabled() {
        return;
    }
    if let Ok(mut guard) = WRITER.try_lock() {
        if let Some(writer) = guard.as_mut() {
            let _ = writer.flush_now();
        }
    }
}

fn flush_writer() {
    let mut guard = WRITER.lock_or_recover();
    if let Some(writer) = guard.as_mut() {
        let _ = writer.flush_now();
    }
}

pub fn write_session_footer(reason: &str) {
    if !log_policy::file_enabled() {
        return;
    }
    let mut guard = WRITER.lock_or_recover();
    if let Some(writer) = guard.as_mut() {
        let _ = writer.write_session_footer(reason);
    }
}

fn drain_pending_into(writer: &mut RotatingLog) {
    let pending: Vec<String> = {
        let mut guard = PENDING.lock_or_recover();
        std::mem::take(&mut *guard)
    };
    for line in pending {
        let _ = writer.write_line(&line);
    }
}

/// Flushes lines still in the buffer. The buffer is written only when the next record arrives
/// after the grace period, so a process that never learns a host name would lose it on exit; call
/// once from the unload entry.
pub fn flush_pending() {
    if !log_policy::file_enabled() {
        return;
    }
    flush_writer();
    let mut guard = WRITER.lock_or_recover();
    if guard.is_none() {
        let Ok(mut writer) = open_writer_with_policy(&log_policy::policy()) else {
            return;
        };
        drain_pending_into(&mut writer);
        *guard = Some(writer);
        return;
    }
    if let Some(writer) = guard.as_mut() {
        let _ = writer.flush_now();
    }
}

/// Records the host application name and switches the log to `plugin-<format>-<host>.log`.
/// Idempotent: a repeated same name returns at once and `unknown` is not recorded (see the design
/// notes).
pub fn note_host_application(name: &str) {
    if name.is_empty() || name.eq_ignore_ascii_case("unknown") || !log_policy::file_enabled() {
        return;
    }
    // Take WRITER before comparing: name and writer are one session state; only "name unchanged and
    // writer settled" returns early, otherwise buffered early lines must still be written.
    let mut guard = WRITER.lock_or_recover();
    {
        let mut current = HOST_NAME.lock_or_recover();
        if current.as_deref() == Some(name) && guard.is_some() {
            return;
        }
        *current = Some(name.to_owned());
    }
    match open_writer_with_policy(&log_policy::policy()) {
        Ok(mut writer) => {
            drain_pending_into(&mut writer);
            *guard = Some(writer);
        }
        Err(error) => eprintln!("hifishifter: plugin log unavailable: {error}"),
    }
}

/// Platform default log directory (the same as the App's), falling back to the temp directory
/// so a missing `LOCALAPPDATA` cannot stop the plugin.
fn default_log_dir() -> PathBuf {
    hifishifter_kernel::logfile::log_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("hifishifter"))
}

pub fn log_directory() -> PathBuf {
    log_file()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(default_log_dir)
}

pub fn log_file() -> PathBuf {
    // Prefer the path actually opened: `log_path()` is the path that should be used for the
    // current host name, while the opened writer is authoritative.
    if let Some(path) = LOG_PATH.lock_or_recover().clone() {
        return path;
    }
    log_path()
}

/// Installs the process-wide logger once; a host that already has a logger is reported explicitly.
/// The policy is read before `set_logger` because the four tiers, the session header and the "none"
/// tier's zero output must be decided by one policy even when the file log cannot be installed.
pub fn init() {
    INIT.call_once(|| {
        let policy = log_policy::load_initial(&[]);
        if log::set_logger(&LOGGER).is_err() {
            // G5: with a host logger installed, file logging and level control are all inactive.
            log_policy::mark_host_logger_owned();
            eprintln!(
                "hifishifter: host already installed a global logger; file logging unavailable (HIFISHIFTER_PLUGIN_LOG can pin a fallback path)"
            );
        }
        let _ = STARTED.set(std::time::Instant::now());
        // The "none" tier creates no directory; other tiers stay writable before the first Help
        // menu opening.
        if policy.file_enabled {
            let dir = log_path();
            if let Some(dir) = dir.parent() {
                if let Err(error) = std::fs::create_dir_all(dir) {
                    log_policy::mark_unhealthy(&format!("create plugin log dir failed: {error}"));
                }
            }
        }
        install_panic_hook();
    });
}

/// Writes panic details into the log (the plugin runs in the host process, and after a crash the
/// log is all the user has; the App already had this hook).
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        let location = info.location().map(|l| l.to_string()).unwrap_or_default();
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        // The log facade may go through a host backend; also write one line straight to the file
        // because the host may not process logs after a panic.
        let text = format!("PANIC: thread '{name}' panicked at {location}: {payload}");
        let line = logfile::format_record(
            log::Level::Error,
            "hifishifter_plugin::panic",
            &logfile::log_field(&text, 4000),
        );
        // Evidence first: the panic is the most important entry of the last-fault context, and the
        // main log may not accept it now (`WRITER` held / buffer not flushed).
        logfile::record_evidence(log::Level::Error, &line);
        if log_policy::policy().host_sink {
            if let Some(sink) = HOST_SINK.get() {
                sink(log::Level::Error, &line);
            }
        }
        {
            // `try_lock`, not `lock`: the hook runs on any thread's panic, including one inside
            // `FileLogger::log` holding `WRITER`, where `lock` would self-deadlock. Give up this
            // line if busy (`previous(info)` still runs).
            if log_policy::file_enabled() {
                if let Ok(mut guard) = WRITER.try_lock() {
                    if let Some(writer) = guard.as_mut() {
                        let _ = writer.write_line(&line);
                        let _ = writer.flush_now();
                        let _ = writer.write_session_footer("panic");
                    }
                }
            }
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests;

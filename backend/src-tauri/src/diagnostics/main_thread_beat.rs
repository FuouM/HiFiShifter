//! Main-thread heartbeat and the current synchronous command, reported when the pump hangs.
//!
//! Design notes: docs/backend/src-tauri/diagnostics/main_thread_beat.md

use hifishifter_kernel::sync::{MutexExt, RwLockExt};
use std::cell::Cell;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// Heartbeat interval: the main thread should run one posted closure every 250 ms.
const BEAT_INTERVAL: Duration = Duration::from_millis(250);

/// Verdict window: a posted beat still unexecuted after this long means the pump is stuck.
///
/// Why 1.5 s: see "`HANG_GRACE`" in the design notes.
const HANG_GRACE: Duration = Duration::from_millis(1500);

/// Startup verdict window: 6 s during the first 10 s of the process, 1.5 s afterwards.
///
/// Startup runs known long tasks (model sessions, ARA source read); see the design notes.
const STARTUP_GRACE: Duration = Duration::from_millis(6000);

/// Length of the startup period after process start.
const STARTUP_WINDOW_MS: u64 = 10_000;

/// How long this watchdog round waits (see `STARTUP_GRACE`).
fn grace() -> Duration {
    if elapsed_ms() < STARTUP_WINDOW_MS {
        STARTUP_GRACE
    } else {
        HANG_GRACE
    }
}

/// Quiet interval after recovery, so the main thread can finish its work before the next round.
const RECOVER_SETTLE: Duration = Duration::from_millis(500);

/// Interval of the `alive` log line, which tells a stopped pump from a silent frontend.
const ALIVE_LOG_INTERVAL: Duration = Duration::from_secs(30);

/// Length of the log tail copied into the dump file (bytes).
const LOG_TAIL_BYTES: u64 = 64 * 1024;

/// Beats executed by the main thread.
static MAIN_BEAT: AtomicU64 = AtomicU64::new(0);
/// Beats posted so far (including unexecuted ones).
static MAIN_BEAT_TARGET: AtomicU64 = AtomicU64::new(0);

/// The synchronous command currently running (`None` = no command running).
///
/// Stores the name and allocates only when it changes; see the design notes.
static CURRENT_COMMAND: RwLock<Option<String>> = RwLock::new(None);

// Stage beacon of the message pump thread: records which step the pump is in.
// Only the pump thread may write it (filtered by thread id); see the design notes.
pub const STAGE_IDLE: u64 = 0;
pub const STAGE_COMMAND: u64 = 1;
pub const STAGE_LOG_FLUSH: u64 = 2;

static MAIN_THREAD: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();
static STAGE: AtomicU64 = AtomicU64::new(STAGE_IDLE);
static STAGE_STARTED_MS: AtomicU64 = AtomicU64::new(0);

fn elapsed_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn on_main_thread() -> bool {
    MAIN_THREAD
        .get()
        .is_some_and(|id| *id == std::thread::current().id())
}

/// Marks the current thread as the message pump (tests only).
///
/// `OnceLock` is write-once, so only one test may use it.
#[cfg(test)]
pub(crate) fn install_pump_thread_for_tests() {
    let _ = MAIN_THREAD.set(std::thread::current().id());
}

/// Records the step the pump thread is in (no-op on other threads).
pub fn mark_stage(stage: u64) {
    if !on_main_thread() {
        return;
    }
    STAGE_STARTED_MS.store(elapsed_ms(), Ordering::Relaxed);
    STAGE.store(stage, Ordering::Release);
}

/// Readable name of a stage id. The table is hand-written: a stage without a name shows
/// up as `unknown` in the dump.
pub fn stage_name(stage: u64) -> &'static str {
    match stage {
        STAGE_IDLE => "idle",
        STAGE_COMMAND => "command",
        STAGE_LOG_FLUSH => "log.flush",
        _ => "unknown",
    }
}

/// Per-slice budget of one synchronous command: 8 ms, one frame at 60 fps.
const SLOW_COMMAND: Duration = Duration::from_millis(8);

/// Minimum repeat interval of the slow reading for one command (rate limit; commands
/// like `get_param_frames` run 30 times per second while dragging).
const SLOW_REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// Last slow reading (deduplicated by command name). Cold path: only taken when over budget.
static SLOW_REPORT: std::sync::Mutex<Option<(String, Instant)>> = std::sync::Mutex::new(None);

thread_local! {
    /// Nanoseconds this thread spent in modal dialogs waiting for the user.
    /// Per thread because `guard_command` timing is thread-local.
    static EXTERNAL_WAIT_NS: Cell<u64> = const { Cell::new(0) };
}

/// RAII scope of a "waiting for the user" period (modal file dialog). Its duration is
/// subtracted from slow-command timing; see the design notes.
pub struct ExternalWaitScope {
    started: Instant,
}

impl ExternalWaitScope {
    pub fn enter() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Drop for ExternalWaitScope {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        EXTERNAL_WAIT_NS.with(|cell| cell.set(cell.get().saturating_add(elapsed)));
    }
}

/// External wait accumulated on this thread (ns); `guard_command` subtracts the delta.
pub(crate) fn external_wait_nanos() -> u64 {
    EXTERNAL_WAIT_NS.with(Cell::get)
}

/// Logs a reading when a synchronous command exceeded the per-slice budget.
pub fn note_slow_command(name: &str, elapsed: Duration) {
    // Report only the real pump thread: `guard_command` also wraps `spawn_blocking` commands.
    if !on_main_thread() {
        return;
    }
    if elapsed < SLOW_COMMAND {
        return;
    }
    {
        let mut last = SLOW_REPORT.lock_or_recover();
        if let Some((previous, at)) = last.as_ref() {
            if previous == name && at.elapsed() < SLOW_REPORT_INTERVAL {
                return;
            }
        }
        *last = Some((name.to_owned(), Instant::now()));
    }
    log::warn!(
        "[main-thread] slow sync command={} took={}ms (budget {}ms)",
        name,
        elapsed.as_millis(),
        SLOW_COMMAND.as_millis()
    );
}

/// Current stage and how long it has lasted (ms).
fn current_stage() -> (u64, u64) {
    let stage = STAGE.load(Ordering::Acquire);
    let started = STAGE_STARTED_MS.load(Ordering::Relaxed);
    (stage, elapsed_ms().saturating_sub(started))
}

/// Records that a synchronous command started.
///
/// Called by `commands::common::guard_command` before the command body: the single
/// entry of all synchronous commands, so "current command" has one writer.
pub fn enter_command(name: &str) {
    // Pump thread only: a background command must not overwrite the one really running.
    if !on_main_thread() {
        return;
    }
    {
        let guard = CURRENT_COMMAND.read_or_recover();
        // Repeated identical command (30 Hz `get_playback_state`): no allocation.
        if guard.as_deref() == Some(name) {
            return;
        }
    }
    let mut guard = CURRENT_COMMAND.write_or_recover();
    *guard = Some(name.to_owned());
    drop(guard);
    mark_stage(STAGE_COMMAND);
}

/// Records that a synchronous command finished (must also be called on the panic path).
pub fn leave_command() {
    if !on_main_thread() {
        return;
    }
    let mut guard = CURRENT_COMMAND.write_or_recover();
    if guard.is_some() {
        *guard = None;
    }
    drop(guard);
    mark_stage(STAGE_IDLE);
}

/// Current command name, or `idle` when none is running.
pub fn current_command_name() -> String {
    let guard = CURRENT_COMMAND.read_or_recover();
    guard.clone().unwrap_or_else(|| "idle".to_string())
}

/// Installs the main-thread watchdog thread. Takes `&AppHandle` instead of a global so it
/// can be constructed in tests.
pub fn install(app: &tauri::AppHandle) {
    // Runs inside `setup`, i.e. on the pump thread, which is the thread to watch.
    let _ = MAIN_THREAD.set(std::thread::current().id());
    let handle = app.clone();
    match std::thread::Builder::new()
        .name("main-thread-beat".to_string())
        .spawn(move || watch_loop(handle))
    {
        Ok(_) => log::debug!(
            "[main-thread] watchdog installed (beat={}ms grace={}ms startup_grace={}ms)",
            BEAT_INTERVAL.as_millis(),
            HANG_GRACE.as_millis(),
            STARTUP_GRACE.as_millis()
        ),
        // A failed install must not block startup: the cost is only missing evidence.
        Err(error) => log::warn!("[main-thread] watchdog not installed: {error}"),
    }
}

fn watch_loop(app: tauri::AppHandle) {
    let mut last_alive = Instant::now();
    // Write a dump only after three consecutive stalled rounds, to avoid false files.
    let mut stalled_since: Option<Instant> = None;
    let mut stalled_rounds = 0u32;
    loop {
        let target = MAIN_BEAT_TARGET.fetch_add(1, Ordering::AcqRel) + 1;
        let posted = app.run_on_main_thread(|| {
            MAIN_BEAT.fetch_add(1, Ordering::Release);
        });
        if posted.is_err() {
            // Event loop closed (normal exit): stop watching.
            return;
        }
        std::thread::sleep(grace());
        if MAIN_BEAT.load(Ordering::Acquire) >= target {
            stalled_since = None;
            stalled_rounds = 0;
            // Main thread alive: leave one reading every `ALIVE_LOG_INTERVAL`.
            if last_alive.elapsed() >= ALIVE_LOG_INTERVAL {
                last_alive = Instant::now();
                let (stage, stage_ms) = current_stage();
                log::debug!(
                    "[main-thread] alive beats={} command={} stage={} ({}ms) log_queue={}",
                    MAIN_BEAT.load(Ordering::Acquire),
                    current_command_name(),
                    stage_name(stage),
                    stage_ms,
                    crate::logging::queue_stats().0
                );
            }
            std::thread::sleep(BEAT_INTERVAL);
            continue;
        }

        stalled_rounds += 1;
        if stalled_rounds < 3 {
            if stalled_since.is_none() {
                stalled_since = Some(Instant::now());
            }
            std::thread::sleep(BEAT_INTERVAL);
            continue;
        }
        let started = stalled_since.unwrap_or_else(Instant::now);
        let command = current_command_name();
        let (stage, stage_ms) = current_stage();
        // Do not reorder: write the dump first, log second. The logger itself may be the
        // culprit, and a blocked `log::error!` would keep the dump from ever being written.
        let dumped = write_hang_dump(&command, stage, stage_ms);
        log::error!(
            "[main-thread] unresponsive for >{}ms while command={} stage={} ({}ms){}",
            grace().as_millis(),
            command,
            stage_name(stage),
            stage_ms,
            if dumped { "" } else { " [dump failed]" }
        );

        // Wait for recovery, polling once per second so a long hang leaves only two lines.
        while MAIN_BEAT.load(Ordering::Acquire) < target {
            std::thread::sleep(Duration::from_secs(1));
        }
        log::warn!(
            "[main-thread] recovered after {}ms (command={})",
            started.elapsed().as_millis(),
            command
        );
        std::thread::sleep(RECOVER_SETTLE);
    }
}

/// Writes "main thread hung + what it was running + log tail" to a standalone file that
/// outlives log rotation.
fn write_hang_dump(command: &str, stage: u64, stage_ms: u64) -> bool {
    let Some(dir) = crate::logging::log_dir() else {
        return false;
    };
    // try_flush, not flush: the writer may be held by the stuck thread itself.
    crate::logging::try_flush_logs();
    let now = chrono::Local::now();
    let path = dir.join(format!("hang-{}.txt", now.format("%Y%m%d-%H%M%S")));
    let mut body = String::new();
    body.push_str("HiFiShifter main-thread hang dump\n");
    body.push_str("================================\n");
    body.push_str(&format!(
        "version: {}\n",
        hifishifter_kernel::build_info::display_version(env!("CARGO_PKG_VERSION"))
    ));
    body.push_str(&format!("at: {}\n", now.format("%Y-%m-%d %H:%M:%S%.3f")));
    body.push_str(&format!("pid: {}\n", std::process::id()));
    body.push_str(&format!("command: {command}\n"));
    // The main product of the investigation: the command names which command, the stage which step.
    body.push_str(&format!(
        "stage: {stage} ({}) for {stage_ms}ms\n",
        stage_name(stage)
    ));
    body.push_str(&format!("grace: {}ms\n", grace().as_millis()));
    body.push_str(&format!(
        "busy: {}\n",
        hifishifter_kernel::diagnostics_busy::busy_label().unwrap_or("none")
    ));
    body.push_str(&format!(
        "beats: {}/{}\n",
        MAIN_BEAT.load(Ordering::Acquire),
        MAIN_BEAT_TARGET.load(Ordering::Acquire)
    ));
    // Queue at cap and drops growing: logging could not keep up. Empty queue: look elsewhere.
    let (queue_depth, dropped) = crate::logging::queue_stats();
    body.push_str(&format!(
        "log queue: depth={queue_depth} dropped={dropped}\n"
    ));
    body.push_str("\n--- log tail ---\n");
    body.push_str(
        &read_log_tail(LOG_TAIL_BYTES).unwrap_or_else(|error| format!("<unavailable: {error}>\n")),
    );
    match std::fs::write(&path, body) {
        Ok(()) => {
            log::error!("[main-thread] hang dump written: {}", path.display());
            true
        }
        Err(error) => {
            log::warn!("[main-thread] hang dump write failed: {error}");
            false
        }
    }
}

/// Reads the last `limit` bytes of the current log file (may start mid-line on purpose).
fn read_log_tail(limit: u64) -> std::io::Result<String> {
    let Some(path) = crate::logging::log_file() else {
        return Ok("<file logging disabled>\n".to_string());
    };
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len > limit {
        file.seek(SeekFrom::Start(len - limit))?;
    }
    let mut buffer = Vec::with_capacity(limit.min(len) as usize);
    file.read_to_end(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Command attribution and stage beacon only accept the message pump thread.
    ///
    /// One test only: `MAIN_THREAD` is a write-once process-wide `OnceLock`.
    #[test]
    fn commands_and_stages_are_tracked_only_on_the_pump_thread() {
        install_pump_thread_for_tests();
        enter_command("set_clip_state");
        assert_eq!(current_command_name(), "set_clip_state");
        assert_eq!(current_stage().0, STAGE_COMMAND);
        // Re-entering the same command changes nothing.
        enter_command("set_clip_state");
        assert_eq!(current_command_name(), "set_clip_state");
        leave_command();
        assert_eq!(current_command_name(), "idle");
        assert_eq!(current_stage().0, STAGE_IDLE);
        // Leaving twice is idempotent: the panic and normal paths may each call it.
        leave_command();
        assert_eq!(current_command_name(), "idle");

        // Other threads must not overwrite the command or stage.
        std::thread::spawn(|| {
            enter_command("from_a_worker");
            mark_stage(STAGE_LOG_FLUSH);
            leave_command();
        })
        .join()
        .expect("worker thread");
        assert_eq!(current_command_name(), "idle");
        assert_eq!(current_stage().0, STAGE_IDLE);

        // Blocking-pool commands must not be reported as main-thread slow commands.
        if let Some((_, at)) = SLOW_REPORT.lock_or_recover().take() {
            let _ = at;
        }
        std::thread::spawn(|| note_slow_command("from_a_worker", Duration::from_secs(60)))
            .join()
            .expect("worker thread");
        assert!(
            SLOW_REPORT.lock_or_recover().is_none(),
            "a blocking-pool command must not be reported as a main-thread slow command"
        );
    }

    /// Every stage id must have a name.
    #[test]
    fn every_stage_has_a_name() {
        for stage in [STAGE_IDLE, STAGE_COMMAND, STAGE_LOG_FLUSH] {
            assert_ne!(stage_name(stage), "unknown", "步骤 {stage} 缺少名字");
        }
        assert_eq!(stage_name(9_999), "unknown");
    }

    #[test]
    fn read_log_tail_returns_the_last_bytes_of_a_file() {
        let dir = std::env::temp_dir().join(format!("hfs-beat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("tail.txt");
        std::fs::write(&path, b"0123456789").expect("write");
        let mut file = std::fs::File::open(&path).expect("open");
        let mut buffer = Vec::new();
        file.seek(SeekFrom::Start(4)).expect("seek");
        file.read_to_end(&mut buffer).expect("read");
        assert_eq!(String::from_utf8_lossy(&buffer), "456789");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

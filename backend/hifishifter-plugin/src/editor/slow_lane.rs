//! Independent lane for long tasks: one at a time, per-request reply, never blocks the actor
//! or the UI thread.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/slow_lane.md
//!
//! Iron rule: the worker never touches the UI (`BrowserState`, COM interfaces, `EditorSession`
//! state); it may only push JSON into the `UiSink::response` channel.

use super::session::UiSink;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Mutex, OnceLock};

/// Queue slots. In-flight limit = 4 queued + 1 running = **5**.
///
/// Kept small on purpose; see the design notes.
const SLOW_CAPACITY: usize = 4;

/// Error text when the lane is busy (single source; tests and logs compare against it).
/// Must stay an actionable sentence: `classify_error` treats it as transient and users see it.
pub(crate) const SLOW_BUSY: &str = "a long-running task is already running; wait for it to finish";
const SLOW_UNAVAILABLE: &str = "the slow lane is unavailable; restart the editor view";

/// One slow task.
pub(crate) struct SlowTask {
    pub id: u64,
    /// For logs and diagnostics only; does **not** affect dispatch (that is `commands::lane`).
    pub command: String,
    /// Reply target. `None` = the session actor commits and replies after the computation.
    pub sink: Option<UiSink>,
    /// The work itself. Capture owned data only (never `&EditorSession`, `Rc`, `BrowserState`);
    /// `Send` does not catch that misuse.
    pub work: SlowTaskWork,
    /// Commit step after the computation. Used only when `sink == None`.
    pub commit: Option<SlowTaskCommit>,
}

impl SlowTask {
    pub(crate) fn reply(id: u64, command: String, sink: UiSink, work: SlowTaskWork) -> Self {
        Self {
            id,
            command,
            sink: Some(sink),
            work,
            commit: None,
        }
    }

    /// The lane only computes; the reply must be sent by `commit` on the actor.
    pub(crate) fn commit(
        id: u64,
        command: String,
        work: SlowTaskWork,
        commit: SlowTaskCommit,
    ) -> Self {
        Self {
            id,
            command,
            sink: None,
            work,
            commit: Some(commit),
        }
    }
}

pub(crate) type SlowTaskWork = Box<dyn FnOnce() -> Result<Value, String> + Send>;
pub(crate) type SlowTaskCommit = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// Bookkeeping shared between the lane and its thread.
#[derive(Default)]
struct Shared {
    /// The task currently running (for diagnostics).
    running: Mutex<Option<String>>,
    /// In-flight count (queued + running).
    in_flight: AtomicUsize,
}

impl Shared {
    fn begin(&self, command: &str) {
        if let Ok(mut running) = self.running.lock() {
            *running = Some(command.to_owned());
        }
    }

    fn end(&self) {
        if let Ok(mut running) = self.running.lock() {
            *running = None;
        }
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }

    fn snapshot(&self) -> Value {
        json!({
            "running": self.running.lock().ok().and_then(|running| running.clone()),
            "inFlight": self.in_flight.load(Ordering::Acquire),
            "capacity": SLOW_CAPACITY,
        })
    }
}

/// The lane itself: one resident thread plus a bounded queue.
pub(crate) struct Lane {
    queue: SyncSender<SlowTask>,
    shared: std::sync::Arc<Shared>,
}

impl Lane {
    fn new() -> Result<Self, String> {
        let shared = std::sync::Arc::new(Shared::default());
        let (queue, receiver) = sync_channel(SLOW_CAPACITY);
        let worker_shared = std::sync::Arc::clone(&shared);
        // No `expect`: the first task may initialise the lane on the host UI thread, which has
        // no catch_unwind. Failure degrades to the "lane unavailable" error instead.
        std::thread::Builder::new()
            .name("hfs-slow-lane".into())
            .spawn(move || worker(receiver, worker_shared))
            .map(|_handle| Self { queue, shared })
            .map_err(|error| format!("the slow lane worker failed to start: {error}"))
    }

    fn submit(&self, task: SlowTask) -> Result<(), String> {
        let (id, command) = (task.id, task.command.clone());
        // Count before enqueue: the worker's fetch_sub could otherwise run between enqueue and
        // the count and wrap it. Add first, send second; at worst the count is over by 1.
        self.shared.in_flight.fetch_add(1, Ordering::AcqRel);
        match self.queue.try_send(task) {
            Ok(()) => {
                log::info!("[ara] slow lane: queued {command} (id={id})");
                Ok(())
            }
            Err(error) => {
                self.shared.in_flight.fetch_sub(1, Ordering::AcqRel);
                if matches!(error, std::sync::mpsc::TrySendError::Disconnected(_)) {
                    // Worker thread died: report "unavailable", not "busy" (nobody is running
                    // and every later submit fails).
                    log::error!("[ara] slow lane: worker gone; rejecting {command} (id={id})");
                    return Err(SLOW_UNAVAILABLE.to_string());
                }
                log::warn!(
                    "[ara] slow lane: rejected {command} (id={id}) — another long task is running"
                );
                Err(SLOW_BUSY.to_string())
            }
        }
    }

    fn snapshot(&self) -> Value {
        self.shared.snapshot()
    }
}

/// Lazy handle to the process-wide lane. The whole `Result` is cached.
fn lane() -> Result<&'static Lane, String> {
    static LANE: OnceLock<Result<Lane, String>> = OnceLock::new();
    LANE.get_or_init(Lane::new).as_ref().map_err(String::clone)
}

/// Submits a slow task. Returns immediately; the lane thread sends the reply.
pub(crate) fn submit(task: SlowTask) -> Result<(), String> {
    lane()?.submit(task)
}

/// Waits for the lane to drain before unload. Returns whether it reached zero in time
/// (an unavailable lane counts as idle). Bounded wait, not join: the module is pinned by
/// `pin_module`, so the thread safely lives until process exit.
pub(crate) fn wait_until_idle(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let busy = match lane() {
            Ok(lane) => lane.shared.in_flight.load(Ordering::Acquire) > 0,
            Err(_) => false,
        };
        if !busy {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Lane state (for the diagnostics bundle).
pub(crate) fn snapshot() -> Value {
    match lane() {
        Ok(lane) => lane.snapshot(),
        Err(error) => json!({
            "running": null,
            "inFlight": 0,
            "capacity": SLOW_CAPACITY,
            "available": false,
            "error": error,
        }),
    }
}

/// Lane thread: runs tasks one by one; every task **must** get exactly one reply.
fn worker(receiver: Receiver<SlowTask>, shared: std::sync::Arc<Shared>) {
    for task in receiver {
        let SlowTask {
            id,
            command,
            sink,
            work,
            commit,
        } = task;
        let started = std::time::Instant::now();
        shared.begin(&command);
        // Pin the module once the task really starts: a host ExitDll -> FreeLibrary during a
        // minutes-long task would leave this thread in unloaded code.
        super::pin_module();
        log::info!("[ara] slow lane: started {command} (id={id})");
        // A panic must neither take down the host nor leave the caller without a reply.
        let outcome = run_task(work);
        let ok = outcome.is_ok();
        log::info!(
            "[ara] slow lane: finished {command} (id={id}) in {}ms ok={ok}",
            started.elapsed().as_millis()
        );
        match (sink, commit) {
            (Some(sink), _) => {
                let response = match outcome {
                    Ok(value) => {
                        json!({"version":1,"viewId":sink.view_id,"id":id,"ok":true,"value":value})
                    }
                    // Same protocol as the actor/view: terminal errors must carry errorKind so
                    // the frontend can tell "retry later" from "session ended".
                    Err(error) => json!({"version":1,"viewId":sink.view_id,"id":id,"ok":false,
                        "errorKind":super::classify_error(&error),
                        "errorCode":super::errors::terminal_error_code(&error),"error":error}),
                };
                // The only reply exit. `response` drops it itself once the view is closed.
                sink.response(response);
            }
            (None, Some(commit)) => commit(outcome),
            (None, None) => {
                log::error!("[ara] slow lane: {command} (id={id}) has no reply or commit path");
            }
        }
        shared.end();
    }
}

/// Runs one task; a panic is folded into an error.
fn run_task(work: Box<dyn FnOnce() -> Result<Value, String> + Send>) -> Result<Value, String> {
    // Tests must not run the real benchmark (three ONNX sessions); they verify routing and
    // replies only.
    #[cfg(test)]
    if tests::passthrough() {
        return Ok(json!({"ok":true,"dry_run":true}));
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err("long-running command panicked".to_string()))
}

#[cfg(test)]
pub(crate) mod tests;

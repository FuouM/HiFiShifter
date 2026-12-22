//! Background pre-render scheduling state in one object (refactor plan item T3).
//!
//! The scheduler used to be about 15 process-global statics in `commands/playback.rs` plus the
//! cancel epoch in `commands/render_cancel.rs`, and the audio engine called into
//! `commands::playback` to request renders, which made `audio_engine -> commands::playback ->
//! audio_engine` a cycle. Now:
//!
//! - `RenderScheduler` holds every flag, counter and timestamp; `RENDER_SCHEDULER` is its one
//!   instance (a later step can move it into a runtime object instead of a static);
//! - the request side (debounce, coalescing, restart requests) lives here, so the engine and the
//!   commands depend on this module only;
//! - the pass itself (`commands::playback::start_background_render`) is installed once at
//!   startup with `install_pass_starter`, so this module does not depend on the commands.
//!
//! Semantics are unchanged; `commands/playback/tests/scheduler.rs` pins the state machine.
//!
//! Design notes: docs/backend/src-tauri/commands/playback.md

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

/// Render request debounce window (ms): coalesces render requests during project load.
pub(crate) const BG_RENDER_DEBOUNCE_MS: u64 = 200;

/// Quiet window (ms) of restart requests: pending longer than this escalates to a real cancel.
pub(crate) const BG_RENDER_RESTART_QUIET_WINDOW_MS: u64 = 500;

/// Every piece of background-render scheduling state. All fields are atomics read and written
/// with the same orderings as the statics they replace.
pub(crate) struct RenderScheduler {
    /// A background render pass is active (set by `start_background_render`).
    pub(crate) active: AtomicBool,
    /// Whether the user enabled "background pre-render" (synced by `ui_settings.rs`).
    pub(crate) auto_enabled: AtomicBool,
    /// Background render cancel flag. Set **only** via `render_cancel::request_global_cancel()`
    /// (never `store(true, ..)`), cleared on start/exit of every background pass; foreground
    /// pre-render must NOT read it. Lifecycle contract: docs/backend/src-tauri/commands/playback.md
    pub(crate) cancel: AtomicBool,
    /// Global cancel-request epoch: incremented on every new cancel request.
    pub(crate) cancel_epoch: AtomicU64,
    /// Restart flag (see [`request_restart`]); escalated to a cancel after the quiet window.
    pub(crate) restart_needed: AtomicBool,
    /// Timestamp of the latest restart request (ms since process start); 0 = none pending.
    pub(crate) restart_requested_at_ms: AtomicU64,
    /// Clips were skipped for unfinished pitch analysis; `handle_clip_pitch_ready` consumes it.
    pub(crate) pitch_pending: AtomicBool,
    /// Background render generation, bumped on cancel/start (old threads clean up only on a
    /// match).
    pub(crate) generation: AtomicU64,
    /// Count of completed background render passes.
    pub(crate) pass_epoch: AtomicU64,
    /// Whether a fallback-report thread is already waiting.
    pub(crate) settle_timer_active: AtomicBool,
    /// Pass epoch of the latest report (no duplicate report per round).
    pub(crate) summary_emitted_epoch: AtomicU64,
    /// Whether this load already reported the reuse summary.
    pub(crate) summary_reported: AtomicBool,
    /// Latest render request time (ms), consumed by the scheduler thread.
    pub(crate) requested_at_ms: AtomicU64,
    /// Whether a scheduler thread is already waiting out the debounce window.
    pub(crate) scheduler_active: AtomicBool,
    /// Request sequence number for logs.
    pub(crate) request_seq: AtomicU64,
}

impl RenderScheduler {
    pub(crate) const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            auto_enabled: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            cancel_epoch: AtomicU64::new(0),
            restart_needed: AtomicBool::new(false),
            restart_requested_at_ms: AtomicU64::new(0),
            pitch_pending: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            pass_epoch: AtomicU64::new(0),
            settle_timer_active: AtomicBool::new(false),
            summary_emitted_epoch: AtomicU64::new(u64::MAX),
            summary_reported: AtomicBool::new(false),
            requested_at_ms: AtomicU64::new(0),
            scheduler_active: AtomicBool::new(false),
            request_seq: AtomicU64::new(0),
        }
    }
}

/// The scheduler of this process.
pub(crate) static RENDER_SCHEDULER: RenderScheduler = RenderScheduler::new();

/// Starts one background pass (`commands::playback::start_background_render`), installed at
/// startup. Returns the command's JSON (`{"skipped": true, ..}` when a pass is already active).
pub(crate) type PassStarter = fn(tauri::AppHandle) -> serde_json::Value;

static PASS_STARTER: OnceLock<PassStarter> = OnceLock::new();

/// Installs the pass starter; called once from `lib.rs::run` before anything can request a
/// render. A second call is ignored.
pub(crate) fn install_pass_starter(starter: PassStarter) {
    let _ = PASS_STARTER.set(starter);
}

/// Milliseconds since the first call in this process.
pub(crate) fn now_millis() -> u64 {
    static PROCESS_START: OnceLock<std::time::Instant> = OnceLock::new();
    PROCESS_START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Whether the restart request has cooled (`last_requested_at_ms == 0` counts as cooled).
pub(crate) fn bg_render_restart_request_is_stale(last_requested_at_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(last_requested_at_ms) >= BG_RENDER_RESTART_QUIET_WINDOW_MS
}

/// Milliseconds left in the render request's debounce window (0 = start now); pure.
pub(crate) fn render_request_debounce_remaining_ms(last_requested_at_ms: u64, now_ms: u64) -> u64 {
    BG_RENDER_DEBOUNCE_MS.saturating_sub(now_ms.saturating_sub(last_requested_at_ms))
}

/// Request a background render restart (coalescing); does not cancel the in-flight render.
pub(crate) fn request_restart() {
    RENDER_SCHEDULER
        .restart_needed
        .store(true, Ordering::Release);
    RENDER_SCHEDULER
        .restart_requested_at_ms
        .fetch_max(now_millis(), Ordering::Release);
}

/// Start a pass unless one is active (debounced like a request).
pub(crate) fn ensure_pass_running(app: &tauri::AppHandle) {
    if RENDER_SCHEDULER.active.load(Ordering::Relaxed) {
        return;
    }
    schedule_pass(app.clone());
}

/// Request a render round, coalescing requests within the debounce window (flag cleared
/// **before** the pass starts so no request is lost).
fn schedule_pass(app: tauri::AppHandle) {
    let s = &RENDER_SCHEDULER;
    s.requested_at_ms.fetch_max(now_millis(), Ordering::Release);
    if s.scheduler_active.swap(true, Ordering::AcqRel) {
        // A scheduler already waits in this window: coalesced.
        return;
    }

    std::thread::spawn(move || {
        // Wait for a full quiet window (loop: new requests refresh the timestamp).
        loop {
            let last_requested_at = s.requested_at_ms.load(Ordering::Acquire);
            let remaining = render_request_debounce_remaining_ms(last_requested_at, now_millis());
            if remaining == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(remaining));
        }
        s.scheduler_active.store(false, Ordering::Release);
        // A fresh render request supersedes any stale restart marker.
        s.restart_needed.store(false, Ordering::Release);
        let Some(start) = PASS_STARTER.get() else {
            log::warn!("[bg_render] no pass starter installed; render request dropped");
            return;
        };
        let started = start(app);
        // Lost the race: send a restart request so the in-flight pass converges.
        if started
            .get("skipped")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            request_restart();
        }
    });
}

/// Request a background pre-render round (edit-triggered). Callers may hold the timeline lock
/// (std Mutex is not reentrant), so this is lock-free and the scheduler thread does the start.
pub(crate) fn request_render(app: &tauri::AppHandle) -> serde_json::Value {
    let s = &RENDER_SCHEDULER;
    if !s.auto_enabled.load(Ordering::Relaxed) {
        // Pre-render disabled: last line of defence for clearing the global cancel flag.
        if !s.active.load(Ordering::Relaxed) {
            s.cancel.store(false, Ordering::Release);
        }
        return serde_json::json!({"ok": true, "skipped": true, "reason": "disabled"});
    }

    if s.active.load(Ordering::Relaxed) {
        // Do not cancel the in-flight render at once; record a coalesced restart request.
        request_restart();
        debug_eprintln!(
            "[bg_render] caches invalidated while render active; restart requested (coalesced)"
        );
        return serde_json::json!({"ok": true, "restart_requested": true});
    }

    schedule_pass(app.clone());
    serde_json::json!({"ok": true, "starting": true, "debounced": true})
}

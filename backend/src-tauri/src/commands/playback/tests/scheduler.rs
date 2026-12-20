//! T3 characterization of the background-render scheduler state machine, written against the
//! static flags before they moved into `RenderScheduler` (crate::render_scheduler); the
//! assertions are unchanged. Each test pins one transition the
//! frontend or the engine relies on:
//! - a restart request is coalesced (flag + latest timestamp), never a cancel by itself;
//! - cancel while idle leaves no cancel signal behind (it would abort every later foreground
//!   pre-render) and does not advance the cancel epoch;
//! - cancel while active advances the epoch and raises the flag (exit at the next clip);
//! - both cancels bump the generation and the pass epoch, clear restart and pitch-pending,
//!   and return the load-summary slot.
//!
//! Network of process-global atomics: every test holds `SCHEDULER_TEST_LOCK`.

use std::sync::atomic::Ordering;

use super::super::{cancel_background_render, claim_load_summary_slot};
use crate::commands::render_cancel::{cancel_epoch, SCHEDULER_TEST_LOCK};
use crate::render_scheduler::{request_restart as request_bg_render_restart, RENDER_SCHEDULER};

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SCHEDULER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn reset_idle() {
    RENDER_SCHEDULER.active.store(false, Ordering::Release);
    RENDER_SCHEDULER.cancel.store(false, Ordering::Release);
    RENDER_SCHEDULER
        .restart_needed
        .store(false, Ordering::Release);
    RENDER_SCHEDULER
        .restart_requested_at_ms
        .store(0, Ordering::Release);
    RENDER_SCHEDULER
        .pitch_pending
        .store(false, Ordering::Release);
}

#[test]
fn a_restart_request_is_coalesced_and_keeps_the_latest_timestamp() {
    let _serial = serial();
    reset_idle();
    let epoch = cancel_epoch();

    request_bg_render_restart();
    assert!(RENDER_SCHEDULER.restart_needed.load(Ordering::Acquire));
    let first = RENDER_SCHEDULER
        .restart_requested_at_ms
        .load(Ordering::Acquire);

    // A later request never moves the timestamp backwards (fetch_max).
    RENDER_SCHEDULER
        .restart_requested_at_ms
        .store(first + 1_000_000, Ordering::Release);
    request_bg_render_restart();
    assert_eq!(
        RENDER_SCHEDULER
            .restart_requested_at_ms
            .load(Ordering::Acquire),
        first + 1_000_000
    );

    // A restart request alone is not a cancel.
    assert!(!RENDER_SCHEDULER.cancel.load(Ordering::Acquire));
    assert_eq!(cancel_epoch(), epoch);
    reset_idle();
}

#[test]
fn cancel_while_idle_leaves_no_cancel_signal_and_bumps_generation() {
    let _serial = serial();
    reset_idle();
    RENDER_SCHEDULER.cancel.store(true, Ordering::Release); // a stale leftover
    RENDER_SCHEDULER
        .restart_needed
        .store(true, Ordering::Release);
    RENDER_SCHEDULER
        .pitch_pending
        .store(true, Ordering::Release);
    let _ = claim_load_summary_slot(1); // the slot is now taken
    let epoch = cancel_epoch();
    let generation = RENDER_SCHEDULER.generation.load(Ordering::Acquire);
    let pass = RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire);

    let out = cancel_background_render(None);

    assert_eq!(out, serde_json::json!({"ok": true, "was_active": false}));
    assert!(!RENDER_SCHEDULER.active.load(Ordering::Acquire));
    assert!(
        !RENDER_SCHEDULER.cancel.load(Ordering::Acquire),
        "idle cancel clears the flag"
    );
    assert_eq!(
        cancel_epoch(),
        epoch,
        "idle cancel does not advance the epoch"
    );
    assert!(!RENDER_SCHEDULER.restart_needed.load(Ordering::Acquire));
    assert!(!RENDER_SCHEDULER.pitch_pending.load(Ordering::Acquire));
    assert_eq!(
        RENDER_SCHEDULER.generation.load(Ordering::Acquire),
        generation + 1
    );
    assert_eq!(
        RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire),
        pass + 1
    );
    // The load-summary slot is returned: the next load may report again.
    assert!(claim_load_summary_slot(1));
    reset_idle();
}

#[test]
fn cancel_while_active_raises_the_flag_through_a_new_epoch() {
    let _serial = serial();
    reset_idle();
    RENDER_SCHEDULER.active.store(true, Ordering::Release);
    let epoch = cancel_epoch();
    let generation = RENDER_SCHEDULER.generation.load(Ordering::Acquire);

    let out = cancel_background_render(None);

    assert_eq!(out, serde_json::json!({"ok": true, "was_active": true}));
    assert!(!RENDER_SCHEDULER.active.load(Ordering::Acquire));
    assert!(
        RENDER_SCHEDULER.cancel.load(Ordering::Acquire),
        "the running pass must see the cancel"
    );
    assert_eq!(cancel_epoch(), epoch + 1);
    assert_eq!(
        RENDER_SCHEDULER.generation.load(Ordering::Acquire),
        generation + 1
    );
    reset_idle();
}

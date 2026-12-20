//! T3 characterization of the background-render scheduler state machine, written against the
//! static flags before they move into `RenderScheduler`. Each test pins one transition the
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

use super::super::{
    cancel_background_render, claim_load_summary_slot, request_bg_render_restart, BG_RENDER_ACTIVE,
    BG_RENDER_CANCEL, BG_RENDER_GENERATION, BG_RENDER_PASS_EPOCH, BG_RENDER_PITCH_PENDING,
    BG_RENDER_RESTART_NEEDED, BG_RENDER_RESTART_REQUESTED_AT_MS,
};
use crate::commands::render_cancel::{cancel_epoch, SCHEDULER_TEST_LOCK};

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SCHEDULER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn reset_idle() {
    BG_RENDER_ACTIVE.store(false, Ordering::Release);
    BG_RENDER_CANCEL.store(false, Ordering::Release);
    BG_RENDER_RESTART_NEEDED.store(false, Ordering::Release);
    BG_RENDER_RESTART_REQUESTED_AT_MS.store(0, Ordering::Release);
    BG_RENDER_PITCH_PENDING.store(false, Ordering::Release);
}

#[test]
fn a_restart_request_is_coalesced_and_keeps_the_latest_timestamp() {
    let _serial = serial();
    reset_idle();
    let epoch = cancel_epoch();

    request_bg_render_restart();
    assert!(BG_RENDER_RESTART_NEEDED.load(Ordering::Acquire));
    let first = BG_RENDER_RESTART_REQUESTED_AT_MS.load(Ordering::Acquire);

    // A later request never moves the timestamp backwards (fetch_max).
    BG_RENDER_RESTART_REQUESTED_AT_MS.store(first + 1_000_000, Ordering::Release);
    request_bg_render_restart();
    assert_eq!(
        BG_RENDER_RESTART_REQUESTED_AT_MS.load(Ordering::Acquire),
        first + 1_000_000
    );

    // A restart request alone is not a cancel.
    assert!(!BG_RENDER_CANCEL.load(Ordering::Acquire));
    assert_eq!(cancel_epoch(), epoch);
    reset_idle();
}

#[test]
fn cancel_while_idle_leaves_no_cancel_signal_and_bumps_generation() {
    let _serial = serial();
    reset_idle();
    BG_RENDER_CANCEL.store(true, Ordering::Release); // a stale leftover
    BG_RENDER_RESTART_NEEDED.store(true, Ordering::Release);
    BG_RENDER_PITCH_PENDING.store(true, Ordering::Release);
    let _ = claim_load_summary_slot(1); // the slot is now taken
    let epoch = cancel_epoch();
    let generation = BG_RENDER_GENERATION.load(Ordering::Acquire);
    let pass = BG_RENDER_PASS_EPOCH.load(Ordering::Acquire);

    let out = cancel_background_render(None);

    assert_eq!(out, serde_json::json!({"ok": true, "was_active": false}));
    assert!(!BG_RENDER_ACTIVE.load(Ordering::Acquire));
    assert!(
        !BG_RENDER_CANCEL.load(Ordering::Acquire),
        "idle cancel clears the flag"
    );
    assert_eq!(
        cancel_epoch(),
        epoch,
        "idle cancel does not advance the epoch"
    );
    assert!(!BG_RENDER_RESTART_NEEDED.load(Ordering::Acquire));
    assert!(!BG_RENDER_PITCH_PENDING.load(Ordering::Acquire));
    assert_eq!(BG_RENDER_GENERATION.load(Ordering::Acquire), generation + 1);
    assert_eq!(BG_RENDER_PASS_EPOCH.load(Ordering::Acquire), pass + 1);
    // The load-summary slot is returned: the next load may report again.
    assert!(claim_load_summary_slot(1));
    reset_idle();
}

#[test]
fn cancel_while_active_raises_the_flag_through_a_new_epoch() {
    let _serial = serial();
    reset_idle();
    BG_RENDER_ACTIVE.store(true, Ordering::Release);
    let epoch = cancel_epoch();
    let generation = BG_RENDER_GENERATION.load(Ordering::Acquire);

    let out = cancel_background_render(None);

    assert_eq!(out, serde_json::json!({"ok": true, "was_active": true}));
    assert!(!BG_RENDER_ACTIVE.load(Ordering::Acquire));
    assert!(
        BG_RENDER_CANCEL.load(Ordering::Acquire),
        "the running pass must see the cancel"
    );
    assert_eq!(cancel_epoch(), epoch + 1);
    assert_eq!(BG_RENDER_GENERATION.load(Ordering::Acquire), generation + 1);
    reset_idle();
}

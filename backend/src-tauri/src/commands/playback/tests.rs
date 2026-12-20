use super::{
    bg_render_restart_request_is_stale, clip_work_is_complete, render_priority_key,
    render_request_debounce_remaining_ms, resolve_play_start_sec, should_follow_up_render,
    BG_RENDER_DEBOUNCE_MS, BG_RENDER_RESTART_QUIET_WINDOW_MS,
};

/// The start point is the engine position and is clamped to valid seconds. Regression anchor:
/// when the frontend Redux mirror was passed as the start, "engine at 50 s, mirror at 3 s"
/// started from 3 s; the engine is now the only source, so only NaN/negatives must be kept out
/// of the frame counter.
#[test]
fn the_play_start_point_comes_from_the_engine_and_is_sanitised() {
    assert_eq!(resolve_play_start_sec(12.5), 12.5);
    assert_eq!(resolve_play_start_sec(0.0), 0.0);
    assert_eq!(resolve_play_start_sec(-4.0), 0.0);
    assert_eq!(resolve_play_start_sec(f64::NAN), 0.0);
    assert_eq!(resolve_play_start_sec(f64::INFINITY), 0.0);
}

/// Core of the filter decision: only "key registered **and** entry cached" is removed. Four
/// boundary kinds are covered with controlled stand-ins; the two half-finished states are the
/// most dangerous (a wrong removal makes the snapshot resolve empty PCM and freezes the waiting
/// transport forever).
#[test]
fn completed_clip_ids_only_drops_fully_ready_clips() {
    use hifishifter_kernel::synth_clip_cache::RenderedClipCacheKey;
    use std::collections::HashSet;

    let key = |id: &str, hash: u64| RenderedClipCacheKey {
        clip_id: id.to_string(),
        param_hash: hash,
    };
    let clips = [
        key("done", 1),         // registered + cached: removed
        key("evicted", 2),      // registered but entry evicted by LRU: kept
        key("unregistered", 3), // cached but unregistered: kept (else the transport freezes)
        key("stale-key", 4),    // registered with an old key: kept
        key("fresh", 5),        // brand new: kept
    ];
    // Registry: done / evicted registered the current key; stale-key registered the old key 40.
    let registered: HashSet<String> = ["done", "evicted", "stale-key"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    // Present in the cache: done / unregistered / the old entry of stale-key.
    let cached: HashSet<u64> = [1, 3, 40].into_iter().collect();

    let completed = super::completed_clip_ids(
        clips.iter().map(|k| (k.clip_id.as_str(), k)),
        &registered,
        |k| cached.contains(&k.param_hash),
    );

    assert_eq!(completed.len(), 1, "只有完全就绪的 clip 才该被剔除");
    assert!(completed.contains("done"));
    for kept in ["evicted", "unregistered", "stale-key", "fresh"] {
        assert!(!completed.contains(kept), "{kept} 被误剔，会导致漏渲染");
    }
}

/// Contract of the summary report slot: **at most once per project load**, and an empty project
/// does not take the slot. This maps to a user-visible bug: after load any "zero-cost pass"
/// (e.g. `invalidate_clip_for_pitch_edit` keeping cache entries and only unbinding pending)
/// would satisfy convergence again and re-show "reused by this open" on every pause/play.
#[test]
fn load_summary_slot_is_claimed_once_and_not_by_empty_projects() {
    use super::{claim_load_summary_slot, reset_load_summary_slot};
    let _serial = crate::commands::render_cancel::SCHEDULER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    reset_load_summary_slot();
    // Empty project: takes no slot and consecutive calls are never admitted.
    assert!(!claim_load_summary_slot(0));
    assert!(!claim_load_summary_slot(0));
    // With content: the first passes, later ones are blocked (the fix for "shown twice").
    assert!(claim_load_summary_slot(43), "加载完成后的首次上报必须放行");
    assert!(!claim_load_summary_slot(43), "同一次加载不得重复上报");
    assert!(!claim_load_summary_slot(43));
    // A project switch returns the slot: the new project can report once more.
    reset_load_summary_slot();
    assert!(claim_load_summary_slot(43), "新工程必须能重新上报");

    reset_load_summary_slot();
}

/// "No further work needed" requires both "key registered" and "entry cached". Both half-finished
/// states must count as **needs re-render** (each is a real silent fault): registered without an
/// entry means the entry was evicted by the byte-budget LRU and the snapshot resolves empty PCM;
/// cached without registration means the snapshot (resolving by `pending_rendered_keys`) treats it
/// as unrendered and the waiting transport freezes. Too loose misses renders, too strict returns
/// to spinning over all clips every round.
#[test]
fn clip_work_is_complete_requires_both_registration_and_cache_entry() {
    let key = 0xABCD_u64;
    let other = 0x1234_u64;

    // Both conditions met: complete.
    assert!(clip_work_is_complete(Some(key), key, true));

    // Registered only, entry evicted: must re-render.
    assert!(!clip_work_is_complete(Some(key), key, false));
    // Cached only, unregistered: must re-render (else the transport waits forever).
    assert!(!clip_work_is_complete(None, key, true));
    // Parameters changed (key mismatch): must re-render.
    assert!(!clip_work_is_complete(Some(other), key, true));
    assert!(!clip_work_is_complete(Some(other), key, false));
    // Nothing at all: must render.
    assert!(!clip_work_is_complete(None, key, false));
}

/// Debounce window: a fresh request waits a full window, a newer request restarts the timing, and
/// a fully quiet window can start at once.
#[test]
fn render_request_debounce_waits_for_a_quiet_window() {
    let t0 = 10_000;
    // Just requested: a full window must elapse.
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0),
        BG_RENDER_DEBOUNCE_MS
    );
    // Half the window elapsed.
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 + BG_RENDER_DEBOUNCE_MS / 2),
        BG_RENDER_DEBOUNCE_MS - BG_RENDER_DEBOUNCE_MS / 2
    );
    // Quiet for a full window: can start.
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 + BG_RENDER_DEBOUNCE_MS),
        0
    );
    // Past the window it stays 0 (must not underflow into a huge number).
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 + BG_RENDER_DEBOUNCE_MS * 100),
        0
    );
    // A new request inside the window refreshes the timestamp and restarts the window (coalescing).
    let refreshed = t0 + BG_RENDER_DEBOUNCE_MS - 1;
    assert_eq!(
        render_request_debounce_remaining_ms(refreshed, refreshed),
        BG_RENDER_DEBOUNCE_MS
    );
    // Clock going backwards (should not happen, but must not panic nor wait forever).
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 - 5_000),
        BG_RENDER_DEBOUNCE_MS
    );
}

/// Render priority: the clip covering the playback focus first, then clips after it (timeline
/// order), finally clips before it. Foreground and background rendering share this logic.
#[test]
fn render_priority_favours_clips_at_and_after_the_play_position() {
    // Playback focus at 30 s.
    let anchor = 30.0;

    // Covers the focus (20 s to 40 s).
    let covering = render_priority_key(20.0, 20.0, anchor);
    // After the focus (35 s to 45 s).
    let after = render_priority_key(35.0, 10.0, anchor);
    // Before the focus (0 s to 10 s).
    let before = render_priority_key(0.0, 10.0, anchor);

    assert_eq!(
        covering.0, 0,
        "a clip covering the play position is top priority"
    );
    assert_eq!(after.0, 0, "clips after the play position are relevant");
    assert_eq!(before.0, 1, "clips before the play position are deferred");

    assert!(
        covering < after,
        "the clip being listened to precedes later clips"
    );
    assert!(
        after < before,
        "relevant clips precede already-passed clips"
    );

    // Two clips after the focus: the earlier one on the timeline first.
    let near = render_priority_key(31.0, 5.0, anchor);
    let far = render_priority_key(60.0, 5.0, anchor);
    assert!(near < far, "among upcoming clips the nearest one wins");

    // Boundary: a clip ending exactly at the focus (10 s to 30 s) was already heard: later.
    assert_eq!(
        render_priority_key(10.0, 20.0, anchor).0,
        1,
        "a clip ending exactly at the play position is not relevant"
    );
}

#[test]
fn bg_render_follow_up_requires_progress() {
    // Skipped + progress: run a follow-up round.
    assert!(should_follow_up_render(1, 1));
    // Skipped but no new render this round (all cache hits or all failed): no follow-up. This
    // prevents clips that never become ready from causing a 100% CPU endless render loop.
    assert!(!should_follow_up_render(1, 0));
    // Nothing skipped: no follow-up.
    assert!(!should_follow_up_render(0, 3));
}

#[test]
fn restart_request_not_stale_within_quiet_window() {
    // Request just happened (delta < window): not cooled, not escalated to a cancel.
    assert!(!bg_render_restart_request_is_stale(1_000, 1_000));
    assert!(!bg_render_restart_request_is_stale(
        1_000,
        1_000 + BG_RENDER_RESTART_QUIET_WINDOW_MS - 1
    ));
}

#[test]
fn restart_request_stale_after_quiet_window() {
    // Pending for the window or longer: cooled, the render loop should escalate to a cancel.
    assert!(bg_render_restart_request_is_stale(
        1_000,
        1_000 + BG_RENDER_RESTART_QUIET_WINDOW_MS
    ));
    assert!(bg_render_restart_request_is_stale(
        1_000,
        1_000 + BG_RENDER_RESTART_QUIET_WINDOW_MS * 10
    ));
}

#[test]
fn restart_request_without_timestamp_defaults_to_stale() {
    // A zero timestamp (no record) counts as "requested at process start": a process running
    // longer than the window counts as cooled (immediate-cancel fallback).
    assert!(bg_render_restart_request_is_stale(
        0,
        BG_RENDER_RESTART_QUIET_WINDOW_MS
    ));
    // Process just started, still within the first window: not cooled (same window semantics).
    assert!(!bg_render_restart_request_is_stale(0, 50));
}

#[test]
fn restart_request_clock_regression_never_stale() {
    // Clock going backwards (now < last): saturating subtraction gives 0, not cooled.
    assert!(!bg_render_restart_request_is_stale(5_000, 4_999));
}

// T3 characterization: the scheduler state machine (flags, generation, epochs).
mod scheduler;

use super::*;
use std::sync::{Arc, Mutex as StdMutex};

/// Cases touching the global progress state must run serially to avoid polluting counters.
static GLOBAL_LOCK: StdMutex<()> = StdMutex::new(());

fn reset_for_test(total: usize) {
    set_callback(None);
    reset(total);
}

/// Registers a collector and returns the accumulated event sequence.
fn collect_progress() -> Arc<StdMutex<Vec<f64>>> {
    let seen: Arc<StdMutex<Vec<f64>>> = Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    set_callback(Some(Box::new(move |p| sink.lock().unwrap().push(p))));
    seen
}

fn events(seen: &Arc<StdMutex<Vec<f64>>>) -> Vec<f64> {
    seen.lock().unwrap().clone()
}

#[test]
fn clip_progress_is_fraction_of_total() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(4);

    assert_eq!(current_fraction(), 0.0);
    advance_clip();
    assert_eq!(current_fraction(), 0.25);
    advance_clip();
    advance_clip();
    assert_eq!(current_fraction(), 0.75);

    set_callback(None);
}

#[test]
fn local_progress_combines_done_and_local() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(5);

    let seen = collect_progress();

    advance_clip(); // clip 1 done (done=1)
    report_unit_progress_current(0.0); // clip 2 just started -> (1+0)/5
    report_unit_progress_current(0.5);
    report_unit_progress_current(1.0); // clip 2 finishing -> (1+1)/5

    assert_eq!(events(&seen), vec![0.2, 0.3, 0.4]);

    set_callback(None);
}

#[test]
fn local_progress_clamps_out_of_range_input() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(2);

    let seen = collect_progress();

    report_unit_progress_current(-1.0); // clamped to 0 -> (0+0)/2
    report_unit_progress_current(2.0); // clamped to 1 -> (0+1)/2
    assert_eq!(events(&seen), vec![0.0, 0.5]);

    set_callback(None);
}

#[test]
fn without_callback_report_is_noop_and_zero_total_is_safe() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(0);

    // total=0: no panic, progress stays 0.
    report_unit_progress_current(0.5);
    assert_eq!(current_fraction(), 0.0);

    // No callback: report must not panic (the export path registers none).
    reset_for_test(3);
    report_unit_progress_current(0.5);
    set_callback(None);
}

/// Unit folding arithmetic: in-unit `[0,1]` maps to the matching slice of the clip.
#[test]
fn unit_folding_maps_each_unit_onto_its_slice() {
    // Single unit: equals the input value for value (mono behaves as before).
    assert_eq!(fold_unit_progress(0, 1, 0.0), 0.0);
    assert_eq!(fold_unit_progress(0, 1, 0.37), 0.37);
    assert_eq!(fold_unit_progress(0, 1, 1.0), 1.0);

    // Two units (true stereo): each channel takes half, end to end.
    assert_eq!(fold_unit_progress(0, 2, 0.0), 0.0);
    assert_eq!(fold_unit_progress(0, 2, 1.0), 0.5);
    assert_eq!(fold_unit_progress(1, 2, 0.0), 0.5);
    assert_eq!(fold_unit_progress(1, 2, 1.0), 1.0);

    // Three units: even slices.
    assert!((fold_unit_progress(1, 3, 0.5) - 0.5).abs() < 1e-12);
    assert!((fold_unit_progress(2, 3, 1.0) - 1.0).abs() < 1e-12);
}

/// Out-of-range input must not overflow or misalign: the result always stays in `[0,1]`.
#[test]
fn unit_folding_clamps_degenerate_inputs() {
    // Unit index out of range -> clamped to the last unit (not unit 0, or it is double-counted).
    assert_eq!(fold_unit_progress(9, 2, 1.0), 1.0);
    assert_eq!(fold_unit_progress(9, 2, 0.0), 0.5);
    // units = 0 -> normalised to 1.
    assert_eq!(fold_unit_progress(0, 0, 0.4), 0.4);
    // local out of range -> clamped to [0,1].
    assert_eq!(fold_unit_progress(0, 2, -5.0), 0.0);
    assert_eq!(fold_unit_progress(1, 2, 5.0), 1.0);
    assert_eq!(fold_unit_progress(1, 2, f64::NEG_INFINITY), 0.5);
    assert_eq!(fold_unit_progress(1, 2, f64::INFINITY), 1.0);
    // NaN passes through here (`clamp` returns NaN); the report entry and the gate stop it.
    assert!(fold_unit_progress(1, 2, f64::NAN).is_nan());
}

/// Regression lock: the two channel reports of true stereo must join into one monotonic 0 -> 1.
/// Before the fix each channel ran 0 -> 1 and the bar ran twice (0 -> 50 -> 100, 50 -> 100).
#[test]
fn stereo_channels_yield_one_monotonic_sweep() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    let seen = collect_progress();

    for channel in 0..2usize {
        let _unit = ClipUnitGuard::enter(channel, 2);
        for step in 0..=4 {
            report_unit_progress_current(step as f64 / 4.0);
        }
    }
    advance_clip();
    let _ = gated_fraction();

    let values = events(&seen);
    // Each channel has 5 samples, but the value at the channel junction (0.5) is reported on both
    // sides and merged by the strictly increasing gate: 10 reports give 9 events.
    assert_eq!(
        values.len(),
        9,
        "交界处的重复值应被闸门合并，实际 {values:?}"
    );
    assert_eq!(*values.first().unwrap(), 0.0, "应从 0% 开始");
    assert_eq!(*values.last().unwrap(), 1.0, "最终必须到达 100%");
    for pair in values.windows(2) {
        assert!(
            pair[1] > pair[0],
            "同一轮 pass 内进度必须严格递增，实际出现 {:?} → {:?}（全序列 {:?}）",
            pair[0],
            pair[1],
            values
        );
    }

    set_callback(None);
}

/// Equivalent mono must match the old implementation value for value (no regression).
#[test]
fn mono_clip_matches_legacy_report_path() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    let seen = collect_progress();
    let _unit = ClipUnitGuard::enter(0, 1);
    report_unit_progress_current(0.0);
    report_unit_progress_current(0.25);
    report_unit_progress_current(0.5);

    assert_eq!(events(&seen), vec![0.0, 0.25, 0.5]);
    set_callback(None);
}

/// Guards are stack-like: after an inner one exits the outer unit is restored.
#[test]
fn unit_guard_restores_previous_scope() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    let seen = collect_progress();
    {
        let _outer = ClipUnitGuard::enter(0, 2);
        report_unit_progress_current(1.0); // 0.5
        {
            let _inner = ClipUnitGuard::enter(1, 2);
            report_unit_progress_current(0.0); // 0.5 (equal to the previous -> dropped by the gate)
        }
        // Back in the outer scope: still folded as (0, 2) -> 0.5 -> dropped.
        report_unit_progress_current(1.0);
    }
    // After all guards exit we are back to a single unit: 0.75 is simply 0.75.
    report_unit_progress_current(0.75);

    assert_eq!(events(&seen), vec![0.5, 0.75]);
    set_callback(None);
}

/// Monotonic gate: a fall within a pass is dropped; a new pass may restart low.
#[test]
fn monotonic_gate_drops_rollback_and_resets_per_pass() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    let seen = collect_progress();
    report_unit_progress_current(0.8);
    report_unit_progress_current(0.3); // fall -> dropped
    report_unit_progress_current(0.8); // equal -> dropped
    report_unit_progress_current(0.9);
    assert_eq!(events(&seen), vec![0.8, 0.9]);

    // New pass: high-water mark reset, progress may restart low.
    reset(1);
    report_unit_progress_current(0.1);
    assert_eq!(events(&seen), vec![0.8, 0.9, 0.1]);

    set_callback(None);
}

/// Non-finite progress is always dropped: no event and no pollution of the high-water mark. NaN
/// in the gate makes `value <= prev` always false (permanent pass), while treating it as 0 would
/// rewind the bar to the clip start; dropping at the entry avoids both.
#[test]
fn non_finite_progress_is_dropped_without_poisoning_the_gate() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    let seen = collect_progress();
    report_unit_progress_current(f64::NAN);
    report_unit_progress_current(f64::INFINITY);
    report_unit_progress_current(f64::NEG_INFINITY);
    assert_eq!(events(&seen), Vec::<f64>::new(), "非有限值不应产生任何事件");

    // High-water mark not polluted: later finite values pass/block by the normal rule.
    report_unit_progress_current(0.25);
    report_unit_progress_current(0.1); // fall -> dropped
    assert_eq!(events(&seen), vec![0.25]);

    set_callback(None);
}

/// Without a callback the high-water mark does not advance: the first real report of the pass
/// must not be blocked.
#[test]
fn reports_without_callback_do_not_advance_the_gate() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    set_callback(None);
    report_unit_progress_current(1.0); // no callback: not recorded

    let seen = collect_progress();
    report_unit_progress_current(0.25);
    assert_eq!(events(&seen), vec![0.25]);

    set_callback(None);
}

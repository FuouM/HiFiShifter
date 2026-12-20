use super::*;
use std::sync::{Arc, Mutex as StdMutex};

/// 全局进度状态的用例必须串行执行，避免并行用例互相污染计数器。
static GLOBAL_LOCK: StdMutex<()> = StdMutex::new(());

fn reset_for_test(total: usize) {
    set_callback(None);
    reset(total);
}

/// 注册收集器并返回累积到的事件序列。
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

    advance_clip(); // 第 1 个 clip 完成（done=1）
    report_unit_progress_current(0.0); // 第 2 个 clip 刚开始 → (1+0)/5
    report_unit_progress_current(0.5);
    report_unit_progress_current(1.0); // 第 2 个 clip 收尾 → (1+1)/5

    assert_eq!(events(&seen), vec![0.2, 0.3, 0.4]);

    set_callback(None);
}

#[test]
fn local_progress_clamps_out_of_range_input() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(2);

    let seen = collect_progress();

    report_unit_progress_current(-1.0); // 钳到 0 → (0+0)/2
    report_unit_progress_current(2.0); // 钳到 1 → (0+1)/2
    assert_eq!(events(&seen), vec![0.0, 0.5]);

    set_callback(None);
}

#[test]
fn without_callback_report_is_noop_and_zero_total_is_safe() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(0);

    // total=0：不 panic，进度恒为 0。
    report_unit_progress_current(0.5);
    assert_eq!(current_fraction(), 0.0);

    // 无回调：report 不 panic（导出路径没有注册回调）。
    reset_for_test(3);
    report_unit_progress_current(0.5);
    set_callback(None);
}

/// 单元折叠的算术契约：单元内 `[0,1]` 映射到 clip 内的对应时间片。
#[test]
fn unit_folding_maps_each_unit_onto_its_slice() {
    // 单单元：逐值等于输入（等效单声道与旧实现一致）。
    assert_eq!(fold_unit_progress(0, 1, 0.0), 0.0);
    assert_eq!(fold_unit_progress(0, 1, 0.37), 0.37);
    assert_eq!(fold_unit_progress(0, 1, 1.0), 1.0);

    // 双单元（真立体声）：两个声道各占一半，且首尾相接。
    assert_eq!(fold_unit_progress(0, 2, 0.0), 0.0);
    assert_eq!(fold_unit_progress(0, 2, 1.0), 0.5);
    assert_eq!(fold_unit_progress(1, 2, 0.0), 0.5);
    assert_eq!(fold_unit_progress(1, 2, 1.0), 1.0);

    // 三单元：均匀切片。
    assert!((fold_unit_progress(1, 3, 0.5) - 0.5).abs() < 1e-12);
    assert!((fold_unit_progress(2, 3, 1.0) - 1.0).abs() < 1e-12);
}

/// 越界输入不产生溢出 / 静默错位：整体必须始终落在 `[0,1]`。
#[test]
fn unit_folding_clamps_degenerate_inputs() {
    // 单元下标越界 → 夹到末单元（不是第 0 单元：否则末单元进度被重复计入）。
    assert_eq!(fold_unit_progress(9, 2, 1.0), 1.0);
    assert_eq!(fold_unit_progress(9, 2, 0.0), 0.5);
    // units = 0 → 归一为 1。
    assert_eq!(fold_unit_progress(0, 0, 0.4), 0.4);
    // local 越界 → 钳到 [0,1]。
    assert_eq!(fold_unit_progress(0, 2, -5.0), 0.0);
    assert_eq!(fold_unit_progress(1, 2, 5.0), 1.0);
    assert_eq!(fold_unit_progress(1, 2, f64::NEG_INFINITY), 0.5);
    assert_eq!(fold_unit_progress(1, 2, f64::INFINITY), 1.0);
    // NaN 穿透本函数（`clamp` 对 NaN 返回 NaN），由上报入口与闸门拦下。
    assert!(fold_unit_progress(1, 2, f64::NAN).is_nan());
}

/// 回归锁：**真立体声的双声道上报必须拼出一条单调的 0→1**。
///
/// 这正是用户报告的缺陷 —— 修复前两个声道各自 0→1，进度条跑两遍
///（0%→50%→100%，再 50%→100%）。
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
    // 两个声道各 5 个采样点，但**声道交界处**的值（0.5）两边都会报一次，
    // 被严格递增的闸门合并成一条 —— 于是 10 次上报得到 9 条事件。
    // 这正是"两个声道之间不应出现停顿或重复"的体现。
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

/// 等效单声道的行为必须与旧实现逐值一致（零回归）。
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

/// 守卫是栈式的：内层退出后外层单元恢复，嵌套不会串味。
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
            report_unit_progress_current(0.0); // 0.5（与上一条相等 → 闸门丢弃）
        }
        // 回到外层：仍按 (0, 2) 折叠 → 0.5 → 丢弃。
        report_unit_progress_current(1.0);
    }
    // 守卫全部退出后回到"单单元"：0.75 直接就是 0.75。
    report_unit_progress_current(0.75);

    assert_eq!(events(&seen), vec![0.5, 0.75]);
    set_callback(None);
}

/// 单调闸门：同轮内的回落值被丢弃，新 pass 允许重新起始。
#[test]
fn monotonic_gate_drops_rollback_and_resets_per_pass() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    let seen = collect_progress();
    report_unit_progress_current(0.8);
    report_unit_progress_current(0.3); // 回落 → 丢弃
    report_unit_progress_current(0.8); // 相等 → 丢弃
    report_unit_progress_current(0.9);
    assert_eq!(events(&seen), vec![0.8, 0.9]);

    // 新一轮 pass：高水位归零，进度允许从低位重新开始。
    reset(1);
    report_unit_progress_current(0.1);
    assert_eq!(events(&seen), vec![0.8, 0.9, 0.1]);

    set_callback(None);
}

/// 非有限进度一律丢弃：既不产生事件，也不污染高水位。
///
/// 【为什么这条重要】NaN 一旦进了闸门，`value <= prev` 恒为 false，闸门会
/// 被"永久放行"；而把 NaN 当成 0 又会让进度条倒退到本 clip 起点 ——
/// 正是本次要修的症状。两种坏结果都靠"入口直接丢弃"避免。
#[test]
fn non_finite_progress_is_dropped_without_poisoning_the_gate() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    let seen = collect_progress();
    report_unit_progress_current(f64::NAN);
    report_unit_progress_current(f64::INFINITY);
    report_unit_progress_current(f64::NEG_INFINITY);
    assert_eq!(events(&seen), Vec::<f64>::new(), "非有限值不应产生任何事件");

    // 闸门高水位未被污染：后续有限值按正常规则放行 / 拦截。
    report_unit_progress_current(0.25);
    report_unit_progress_current(0.1); // 回落 → 丢弃
    assert_eq!(events(&seen), vec![0.25]);

    set_callback(None);
}

/// 无回调时不推进高水位：本轮首次真实上报不能被误拦。
#[test]
fn reports_without_callback_do_not_advance_the_gate() {
    let _guard = GLOBAL_LOCK.lock_or_recover();
    reset_for_test(1);

    set_callback(None);
    report_unit_progress_current(1.0); // 无回调：不记账

    let seen = collect_progress();
    report_unit_progress_current(0.25);
    assert_eq!(events(&seen), vec![0.25]);

    set_callback(None);
}

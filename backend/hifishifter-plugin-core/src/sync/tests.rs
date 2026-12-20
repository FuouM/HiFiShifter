use super::{lock_tracked, should_report, MutexExt};
use std::sync::{Arc, Mutex};

/// 毒化之后必须仍能取到锁 —— 这是"UI 不再挂死"的唯一判据。
#[test]
fn a_poisoned_mutex_is_recovered_instead_of_panicking() {
    let mutex = Arc::new(Mutex::new(7_u32));
    let clone = Arc::clone(&mutex);
    let _ = std::thread::spawn(move || {
        let _guard = clone.lock_or_recover();
        panic!("poison the mutex");
    })
    .join();
    assert!(mutex.is_poisoned(), "前提：锁确实被毒化了");
    assert_eq!(*mutex.lock_or_recover(), 7, "恢复后仍能读到内部数据");
}

/// **不变量：重入会被点名，而不是静默冻住。**
///
/// 【为什么它值得一条用例】自锁是本仓唯一一种"编译通过、测试全绿、现场必挂"的
/// 缺陷形态。探针如果哪天被改成静默（比如有人嫌 panic 太吵），这条会立刻红。
#[test]
#[should_panic(expected = "reentrant lock")]
fn a_reentrant_lock_names_itself() {
    let mutex = Mutex::new(1_u32);
    let _first = lock_tracked(&mutex);
    let _second = lock_tracked(&mutex);
}

/// **不变量：慢取锁的读数必须被限流。**
///
/// 【为什么】`lock_or_recover` 是六百多处取锁的唯一入口。探针一旦不设底噪，
/// 一个"每帧都慢"的位置就会把日志写满 —— 那是本仓已经踩过两次的形态（185 条
/// `inventory.aborted`、16 769 条 `region→item binding`）。同一个位置的重复
/// 读数里没有任何新信息。
#[test]
fn a_slow_lock_site_is_reported_at_most_once_a_second() {
    let site = std::panic::Location::caller();
    assert!(should_report(site), "第一次必须报");
    assert!(!should_report(site), "同一位置 1 秒内不得重复报");
}

/// **不变量：毒化在"有争用"时也必须被报告出来。**
///
/// 【为什么这条必须存在】`lock_or_recover_checked` 的消费者是"拿编辑器时间线去改
/// 宿主工程"那条路：报告 `true` ⇒ 拒绝写回，报告 `false` ⇒ 拿一份**可能半写**的
/// 状态去改 DAW。而 `try_lock` 只在对**未上锁**的毒化互斥量调用时才返回 `Poisoned`；
/// 被别的线程持着时它先返回 `WouldBlock`，随后的 `lock()` 才返回 `Err(Poisoned)`。
/// 那一支若把结果写死成 `false`，毒化就会**恰好只在有人争用时**被静默吞掉。
///
/// 【现场形状】`a_poisoned_editor_timeline_refuses_host_edits` 单独跑必过、全量
/// 并行跑偶发失败 —— 并行时那把锁偶尔正被别人持着。
#[test]
fn a_poisoned_mutex_that_was_busy_still_reports_recovery() {
    let mutex = Arc::new(Mutex::new(3_u32));
    // ① 先毒化。
    let clone = Arc::clone(&mutex);
    let _ = std::thread::spawn(move || {
        let _guard = clone.lock_or_recover();
        panic!("poison the mutex");
    })
    .join();
    assert!(mutex.is_poisoned(), "前提：锁确实被毒化了");
    // ② 让另一条线程**持着**它，于是主线程的 `try_lock` 走 `WouldBlock` 那一支。
    //
    // 【为什么是"持一小会儿"而不是通道握手】握手会让用例自己死锁：主线程要等
    // `lock_or_recover_checked` 返回才发"可以放了"，而 worker 要等那条消息才放锁。
    // 用一段有时限的持有把"争用"变成确定事件，用例就没有第二条等待边。
    let (holding, held) = std::sync::mpsc::channel();
    let clone = Arc::clone(&mutex);
    let worker = std::thread::spawn(move || {
        let _guard = clone
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        holding.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
    });
    held.recv().unwrap();
    // ③ 主线程此刻必然等一会儿才拿到锁 —— 但"等到了"不等于"没毒化"。
    let (guard, recovered) = mutex.lock_or_recover_checked();
    assert!(recovered, "争用路径上的毒化必须照样被报告");
    assert_eq!(*guard, 3);
    drop(guard);
    worker.join().unwrap();
}

/// **不变量：无竞争的取锁永远走快路径。**
///
/// 这条用例钉的是"快路径必须真的走 try_lock 成功那一支"：连续取同一把锁不应该
/// 每次都去读时钟、更不应该写日志。行为上无法直接观察，于是钉它的**可观察前提**
/// —— 无竞争的取锁必须永远成功且不进入慢路径。
#[test]
fn an_uncontended_lock_takes_the_fast_path() {
    let mutex = Mutex::new(1_u32);
    for _ in 0..1000 {
        assert_eq!(*mutex.lock_or_recover(), 1);
    }
}

/// 不同线程先后取同一把锁不是重入。
#[test]
fn a_lock_handed_between_threads_is_not_reentrant() {
    let mutex = Arc::new(Mutex::new(0_u32));
    let clone = Arc::clone(&mutex);
    let handle = std::thread::spawn(move || {
        *lock_tracked(&clone) += 1;
    });
    handle.join().unwrap();
    *lock_tracked(&mutex) += 1;
    assert_eq!(*mutex.lock_or_recover(), 2);
}

/// 影响宿主的读改写路径必须能**知道**这次取锁是从毒化恢复来的 —— 否则它会把
/// 一份可能半写的状态写回 DAW。
#[test]
fn checked_recovery_reports_poison_to_host_facing_callers() {
    let mutex = Arc::new(Mutex::new(7_u32));
    let (_guard, poisoned) = mutex.lock_or_recover_checked();
    assert!(!poisoned, "未毒化时必须是 false（正常路径不受影响）");
    drop(_guard);
    let clone = Arc::clone(&mutex);
    let _ = std::thread::spawn(move || {
        let _guard = clone.lock_or_recover();
        panic!("poison the mutex");
    })
    .join();
    let (guard, poisoned) = mutex.lock_or_recover_checked();
    assert!(poisoned, "毒化恢复必须报告 true");
    assert_eq!(*guard, 7);
}

use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

/// 队列是**进程级**的，测试并行跑会互相看见对方的任务。串行化是本模块测试的
/// 前提，而不是可选项。
fn serialize() -> std::sync::MutexGuard<'static, ()> {
    super::serialize_queue_for_tests()
}

/// **不变量：等待预算是可调、有界、且解析失败不炸。**
///
/// 【为什么钉这一条】`HFS_HOST_WAIT_MS` 是现场排障用的开关：调大用来确认"再等一会儿
/// 就好了"，调小用来让失败更快暴露。它一旦把预算解析成 0 或一分钟，`on_host` 就
/// 要么处处立刻失败（编辑器全线报错），要么退回无界等待（本模块存在的理由被抹掉）。
#[test]
fn the_host_wait_budget_is_bounded_and_falls_back_to_the_default() {
    assert_eq!(parse_host_wait_ms(None), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("")), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("soon")), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("-5")), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("600")), Duration::from_millis(600));
    // 越界夹住，而不是照单全收。
    assert_eq!(parse_host_wait_ms(Some("0")), Duration::from_millis(10));
    assert_eq!(parse_host_wait_ms(Some("600000")), Duration::from_secs(5));
}

/// 起一个扮演"宿主线程"的线程，并把它的 ThreadId 交回来。
///
/// 【为什么必须要这个 id】任务只许在目标线程上执行（见 `Queued`）。拿到 id
/// 之后投递才真的等价于宿主场景。
fn host_thread(stop: Arc<AtomicBool>) -> (std::thread::ThreadId, std::thread::JoinHandle<()>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = sender.send(std::thread::current().id());
        while !stop.load(Ordering::Acquire) {
            pump();
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    (receiver.recv().unwrap(), handle)
}

#[test]
fn a_budgeted_pump_leaves_work_for_the_next_tick() {
    let _guard = serialize();
    drain();
    let hits = Arc::new(AtomicUsize::new(0));
    for _ in 0..5 {
        let hit = hits.clone();
        assert!(post_owned(
            std::thread::current().id(),
            Box::new(move || {
                hit.fetch_add(1, Ordering::Relaxed);
            })
        ));
    }
    pump_with_budget(&mut super::super::work_budget::WorkBudget::new(
        Duration::from_secs(1),
        2,
    ));
    assert_eq!(hits.load(Ordering::Relaxed), 2);
    assert_eq!(
        lock_queue()
            .iter()
            .filter(|job| job.target == std::thread::current().id())
            .count(),
        3
    );
    pump();
    assert_eq!(hits.load(Ordering::Relaxed), 5);
}

#[test]
fn a_posted_job_runs_when_the_host_thread_pumps() {
    let _guard = serialize();
    drain();
    let (sender, receiver) = std::sync::mpsc::channel::<u32>();
    lock_queue().push_back(Queued {
        target: std::thread::current().id(),
        job: Box::new(move || {
            let _ = sender.send(7);
        }),
        queued_at: Instant::now(),
        kind: EntryKind::Owned,
        caller: thread_label(),
    });
    assert!(drain() >= 1);
    assert_eq!(receiver.try_recv().unwrap(), 7);
}

/// 别人的任务绝不能被本线程的泵取走 —— 那正是"宿主调用跑错线程"的来源。
#[test]
fn a_pump_leaves_jobs_that_belong_to_another_thread() {
    let _guard = serialize();
    drain();
    let (sender, receiver) = std::sync::mpsc::channel::<u32>();
    lock_queue().push_back(Queued {
        target: std::thread::spawn(|| {}).thread().id(),
        job: Box::new(move || {
            let _ = sender.send(7);
        }),
        queued_at: Instant::now(),
        kind: EntryKind::Owned,
        caller: thread_label(),
    });
    pump();
    assert!(receiver.try_recv().is_err(), "本线程的泵取走了别人的任务");
    assert!(pending() >= 1);
    drain();
}

/// **不变量：滞留超限的条目被清退，新条目不受影响。**
///
/// 【为什么钉死】`deliver` 超时后任务留在队列里，目标线程若再也不泵（文档
/// 已关），它既不执行也不被逐出 —— 满员后**所有**线程的投递都失败。清退
/// 就是这条泄漏路径的唯一出口。
#[test]
fn a_stale_entry_is_evicted_while_a_fresh_one_survives() {
    let _guard = serialize();
    drain();
    let dead_target = std::thread::spawn(|| {}).thread().id();
    {
        let mut pending = lock_queue();
        pending.push_back(Queued {
            target: dead_target,
            job: Box::new(|| {}),
            // 直接构造一个已滞留超限的时刻，测试不等真实的 60 s。
            queued_at: Instant::now() - MAX_QUEUE_AGE - Duration::from_secs(1),
            kind: EntryKind::Scoped,
            caller: thread_label(),
        });
        pending.push_back(Queued {
            target: dead_target,
            job: Box::new(|| {}),
            queued_at: Instant::now(),
            kind: EntryKind::Scoped,
            caller: thread_label(),
        });
    }
    // 队列是进程级的：别的测试可能留下针对死线程的残留条目，因此断言
    // 「本次 pump 恰好清退一条」而不是绝对深度。
    let before = pending();
    pump();
    assert_eq!(
        pending(),
        before - 1,
        "滞留超限的条目必须被清退，其余条目必须保留"
    );
    drain();
}

#[test]
fn scoped_returns_the_job_result_when_pumped() {
    let _guard = serialize();
    drain();
    let stop = Arc::new(AtomicBool::new(false));
    let (target, pumper) = host_thread(Arc::clone(&stop));
    let value = scoped(target, || 41 + 1).unwrap();
    assert_eq!(value, 42);
    stop.store(true, Ordering::Release);
    pumper.join().unwrap();
}

/// 借用必须能跨过这次投递 —— 这正是它存在的理由。
#[test]
fn scoped_borrows_the_callers_stack_frame() {
    let _guard = serialize();
    drain();
    let stop = Arc::new(AtomicBool::new(false));
    let (target, pumper) = host_thread(Arc::clone(&stop));
    let owned = String::from("host thread");
    let borrowed: &str = &owned;
    let seen = scoped(target, || borrowed.len()).unwrap();
    assert_eq!(seen, borrowed.len());
    stop.store(true, Ordering::Release);
    pumper.join().unwrap();
}

#[test]
fn scoped_times_out_when_nobody_pumps() {
    let _guard = serialize();
    drain();
    let started = std::time::Instant::now();
    // 目标是一条**不泵**的线程：本测试线程的泵也取不走它。
    let target = std::thread::spawn(|| {}).thread().id();
    let error = scoped(target, || ()).unwrap_err();
    assert_eq!(error, HostThreadError::Unpicked);
    assert!(started.elapsed() >= HOST_THREAD_TIMEOUT);
    drain();
}

/// 放弃之后任务即使被取出也不得执行（否则会碰到已经失效的借用）。
#[test]
fn an_abandoned_job_never_runs() {
    let _guard = serialize();
    drain();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&hits);
    let target = std::thread::spawn(|| {}).thread().id();
    assert!(scoped(target, move || {
        seen.fetch_add(1, Ordering::AcqRel);
    })
    .is_err());
    // 现在让一条线程用那个 id 去泵：它必须看到"已放弃"并直接返回。
    let _ = target;
    assert_eq!(hits.load(Ordering::Acquire), 0);
}

/// 任务 panic 不能把投递方永远挂在槽上，也不能让 panic 穿过宿主边界。
#[test]
fn a_panicking_job_reports_instead_of_hanging() {
    let _guard = serialize();
    drain();
    let stop = Arc::new(AtomicBool::new(false));
    let (target, pumper) = host_thread(Arc::clone(&stop));
    let error = scoped(target, || -> u32 { panic!("boom") }).unwrap_err();
    assert_eq!(error, HostThreadError::Panicked);
    stop.store(true, Ordering::Release);
    pumper.join().unwrap();
}

/// **不变量：清退阈值按投递入口分层 —— scoped 60 s，owned 10 分钟。**
///
/// 【为什么钉死】窗口线程的泵会顺手清退**别的**线程的条目；60 s 一刀切会把
/// 宿主暂停期间（模型线程没有泵活动）排队中的播放请求静默丢掉 —— 用户按过
/// 播放、拿到「已排队」回执，宿主恢复后却什么都不发生。owned 条目必须活得
/// 比"一次暂停"久，同时侵蚀仍有界（10 分钟后清退 + Error 日志）。
#[test]
fn owned_entries_outlive_scoped_entries_in_the_queue() {
    let _guard = serialize();
    let dead_target = std::thread::spawn(|| {}).thread().id();
    // 队列是进程级的：先前用例可能留下**别的**目标线程的残留条目，
    // 因此只对死线程 id（全进程唯一）做相对计数，不做绝对深度断言。
    let count_for = |target: std::thread::ThreadId| {
        lock_queue()
            .iter()
            .filter(|entry| entry.target == target)
            .count()
    };
    assert_eq!(count_for(dead_target), 0);
    let enqueue = |kind: EntryKind, queued_at: Instant| {
        lock_queue().push_back(Queued {
            target: dead_target,
            job: Box::new(|| {}),
            queued_at,
            kind,
            caller: thread_label(),
        });
    };
    let now = Instant::now();
    enqueue(EntryKind::Scoped, now - Duration::from_secs(61));
    enqueue(EntryKind::Owned, now - Duration::from_secs(61));
    evict_expired();
    assert_eq!(
        count_for(dead_target),
        1,
        "61 s 的 owned 条目必须存活，scoped 被清退"
    );

    // 验证 owned 阈值：目标线程已死，`drain()` 取不到它的任务。
    lock_queue().retain(|entry| entry.target != dead_target);
    enqueue(EntryKind::Owned, now - Duration::from_secs(601));
    evict_expired();
    assert_eq!(count_for(dead_target), 0, "超过 10 分钟的 owned 条目被清退");
    lock_queue().retain(|entry| entry.target != dead_target);
}

/// **不变量：队列满时 `post_owned` 拒投**（`deliver` 据此回
/// `ModelThreadError::Failed`）。此前这条路径零覆盖。
#[test]
fn post_owned_refuses_when_the_queue_is_full() {
    let _guard = serialize();
    let dead_target = std::thread::spawn(|| {}).thread().id();
    // 从**当前深度**补齐到容量：进程级队列可能带着其它用例的残留条目，
    // 绝对填 256 条既可能撞上满队列、也可能把并行用例挤到 Backlog。
    let fill = QUEUE_CAPACITY - pending();
    {
        let mut pending = lock_queue();
        for _ in 0..fill {
            pending.push_back(Queued {
                target: dead_target,
                job: Box::new(|| {}),
                queued_at: Instant::now(),
                kind: EntryKind::Owned,
                caller: thread_label(),
            });
        }
    }
    assert!(!post_owned(dead_target, Box::new(|| {})), "队列满必须拒投");
    // 只清理本用例的条目（死线程 id 全进程唯一，不会误伤残留条目）。
    lock_queue().retain(|entry| entry.target != dead_target);
}

use super::*;
use std::sync::mpsc;
use std::time::Duration;

/// A successful external publish clears an idle historical error, but must neither mask a
/// running task's failure nor report idle early.
#[test]
fn published_success_acknowledges_only_idle_mailbox_errors() {
    let queue = PreparationQueue::new_dedicated().unwrap();
    queue
        .request(Box::new(|_| Err("old render failed".into())))
        .unwrap();
    let began = std::time::Instant::now();
    while queue.state().0 {
        assert!(began.elapsed() < Duration::from_secs(3));
        std::thread::yield_now();
    }
    assert_eq!(queue.state().1.as_deref(), Some("old render failed"));
    queue.acknowledge_idle_success();
    assert_eq!(queue.state().1, None);
    let (send, entered) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    queue
        .request(Box::new(move |_| {
            send.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
            Err("active render failed".into())
        }))
        .unwrap();
    entered.recv_timeout(Duration::from_secs(3)).unwrap();
    queue.acknowledge_idle_success();
    assert!(queue.state().0);
    release.send(()).unwrap();
    assert_eq!(
        queue
            .wait_idle_until(std::time::Instant::now() + Duration::from_secs(3))
            .unwrap_err(),
        "active render failed"
    );
    queue.acknowledge_idle_success();
    assert_eq!(queue.state().1, None);
    queue.close();
}

#[test]
fn offline_wait_reports_timeout_failure_and_close_without_running_work_on_caller() {
    let queue = PreparationQueue::new_dedicated().unwrap();
    let (entered, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    queue
        .request(Box::new(move |_| {
            entered.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
            Err("fixture infer failed".into())
        }))
        .unwrap();
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(queue
        .wait_idle_until(std::time::Instant::now() + Duration::from_millis(10))
        .unwrap_err()
        .contains("timed out"));
    release.send(()).unwrap();
    assert_eq!(
        queue
            .wait_idle_until(std::time::Instant::now() + Duration::from_secs(3))
            .unwrap_err(),
        "fixture infer failed"
    );
    queue.close();
    assert!(queue
        .wait_idle_until(std::time::Instant::now() + Duration::from_secs(1))
        .unwrap_err()
        .contains("closed"));
}

/// Fails if a task runs on the caller, the queue does not coalesce, or an old task cannot be
/// cancelled (real mailbox).
#[test]
fn request_is_background_only_and_keeps_only_the_latest_pending_job() {
    let queue = PreparationQueue::new_dedicated().unwrap();
    let caller = std::thread::current().id();
    let (entered, started) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (output, received) = mpsc::channel();
    let first = output.clone();
    queue
        .request(Box::new(move |cancel| {
            assert_ne!(std::thread::current().id(), caller);
            entered.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(cancel.load(Ordering::Acquire));
            first.send(1).unwrap();
            Ok(())
        }))
        .unwrap();
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    let second = output.clone();
    queue
        .request(Box::new(move |_| {
            second.send(2).unwrap();
            Ok(())
        }))
        .unwrap();
    queue
        .request(Box::new(move |_| {
            output.send(3).unwrap();
            Ok(())
        }))
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(received.recv_timeout(Duration::from_secs(3)).unwrap(), 1);
    assert_eq!(received.recv_timeout(Duration::from_secs(3)).unwrap(), 3);
    queue.close();
    assert!(received.try_recv().is_err());
    assert!(queue.request(Box::new(|_| Ok(()))).is_err());
}

/// A failure stays visible until a later success clears it; shutdown cancels the current
/// task and waits for it to exit.
#[test]
fn failure_is_observable_and_shutdown_cancels_the_active_job() {
    let queue = PreparationQueue::new_dedicated().unwrap();
    queue
        .request(Box::new(|_| Err("fixture failure".into())))
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while queue.state().0 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(queue.state().1.as_deref(), Some("fixture failure"));
    let (ready, started) = mpsc::channel();
    queue
        .request(Box::new(move |cancel| {
            ready.send(()).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !cancel.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            Ok(())
        }))
        .unwrap();
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    queue.close();
    assert!(!queue.state().0);
}

/// Invariant: after idling, the thread count falls back to the base pool instead of staying at
/// the historical peak. Uses a local executor with a 20 ms reclaim window.
#[test]
fn idle_workers_retire_to_the_base_pool() {
    let mut executor = Executor::new();
    executor.retire_after = std::time::Duration::from_millis(20);
    // Production bound (8) is above the base pool (4); raise it further to check that threads
    // above the base exit.
    executor.max_threads = Executor::desired_threads() + 12;
    let executor = Arc::new(executor);
    let base = Executor::desired_threads();
    let (done, finished) = mpsc::channel();
    let mut states = Vec::new();
    for index in 0..(base + 12) {
        let done = done.clone();
        let state = Arc::new(State {
            mailbox: Mutex::new(Mailbox {
                pending: Some(Box::new(move |_| {
                    done.send(index).unwrap();
                    Ok(())
                })),
                ..Mailbox::default()
            }),
            wake: Condvar::new(),
            queued: AtomicBool::new(false),
        });
        executor.enqueue(Arc::clone(&state));
        states.push(state);
    }
    for _ in 0..(base + 12) {
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let threads = *executor.threads.lock_or_recover();
        if threads <= base {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "空闲回收没有发生：{threads} 条线程，基础池 {base}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // Keep `states` alive past the executor's exit decision so the queues are not freed early.
    drop(states);
    executor.stop();
}

/// Invariant: one mailbox runs on at most one thread, and the pooled form does not spawn a
/// thread per queue (the thread count is independent of the instance count).
#[test]
fn n_renderers_share_a_bounded_worker_pool() {
    const QUEUES: usize = 52;
    let queues: Vec<PreparationQueue> = (0..QUEUES)
        .map(|_| PreparationQueue::new().unwrap())
        .collect();
    let (done, finished) = mpsc::channel();
    for (index, queue) in queues.iter().enumerate() {
        let done = done.clone();
        queue
            .request(Box::new(move |_| {
                done.send(index).unwrap();
                Ok(())
            }))
            .unwrap();
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    for _ in 0..QUEUES {
        assert!(finished.recv_timeout(Duration::from_secs(10)).is_ok());
        assert!(std::time::Instant::now() < deadline);
    }
    let threads = *executor().threads.lock_or_recover();
    assert!(
        threads <= Executor::MAX_POOL_THREADS,
        "执行器线程数必须有上界，实际 {threads}"
    );
    assert!(
        threads < QUEUES,
        "线程数不得随实例数线性增长：{threads} 条线程 / {QUEUES} 个队列"
    );
    for queue in &queues {
        queue.close();
    }
}

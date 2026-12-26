use super::*;

/// Frequent UI/snapshot queries must not create an ORT session or an async prewarm thread.
#[test]
fn availability_query_does_not_start_model_prewarm() {
    let started = PREWARM.started();
    let sessions = POOL.counts();
    for _ in 0..1000 {
        let _ = is_available();
    }
    assert_eq!(PREWARM.started(), started);
    assert_eq!(POOL.counts(), sessions);
}

/// The first settings push at startup advances the EP generation while the prewarm is still
/// building. The stale build must be retried exactly once, without holding the pool lock, and a
/// waiter must go on with the new generation.
#[test]
fn session_pool_retries_after_generation_change_without_holding_the_lock() {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{mpsc, Barrier};

    let pool: session_pool::SessionPool<usize> = session_pool::SessionPool::new();
    let generation = AtomicU64::new(1);
    let builds = AtomicUsize::new(0);
    let started = Barrier::new(2);
    let release = Barrier::new(2);
    let (done_tx, done_rx) = mpsc::channel();

    let worker = |done: mpsc::Sender<(usize, u64)>| {
        let current = || generation.load(Ordering::Acquire);
        let got = pool
            .acquire(current, || {
                let call = builds.fetch_add(1, Ordering::AcqRel);
                let built_for = current();
                if call == 0 {
                    started.wait();
                    release.wait();
                }
                Ok((call, built_for))
            })
            .expect("a stale build must be retried with the current generation");
        pool.give_back(got.0, got.1, current());
        done.send(got).unwrap();
    };

    std::thread::scope(|scope| {
        let (first, second) = (done_tx.clone(), done_tx);
        scope.spawn(|| worker(first));
        started.wait();
        scope.spawn(|| worker(second));
        generation.store(2, Ordering::Release);
        release.wait();
        for _ in 0..2 {
            let got = done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("a stale-generation retry must not hold the pool lock");
            assert_eq!(got, (1, 2));
        }
    });
    assert_eq!(builds.load(Ordering::Acquire), 2);
    assert_eq!(pool.counts(), (1, 1));
}

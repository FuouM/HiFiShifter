use super::{lock_tracked, should_report, MutexExt};
use std::sync::{Arc, Mutex};

/// A poisoned lock must still be acquirable: the only criterion for "the UI no longer hangs".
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

/// Invariant: re-entry is named, not frozen silently (see `sync/tests.md`).
#[test]
#[should_panic(expected = "reentrant lock")]
fn a_reentrant_lock_names_itself() {
    let mutex = Mutex::new(1_u32);
    let _first = lock_tracked(&mutex);
    let _second = lock_tracked(&mutex);
}

/// Invariant: slow-lock readings are rate limited (see `sync/tests.md`).
#[test]
fn a_slow_lock_site_is_reported_at_most_once_a_second() {
    let site = std::panic::Location::caller();
    assert!(should_report(site), "第一次必须报");
    assert!(!should_report(site), "同一位置 1 秒内不得重复报");
}

/// Invariant: poisoning is also reported under contention (see `sync/tests.md`).
#[test]
fn a_poisoned_mutex_that_was_busy_still_reports_recovery() {
    let mutex = Arc::new(Mutex::new(3_u32));
    // 1. Poison it first.
    let clone = Arc::clone(&mutex);
    let _ = std::thread::spawn(move || {
        let _guard = clone.lock_or_recover();
        panic!("poison the mutex");
    })
    .join();
    assert!(mutex.is_poisoned(), "前提：锁确实被毒化了");
    // 2. Let another thread hold it, so the main thread's `try_lock` takes the `WouldBlock`
    // branch. A timed hold, not a channel handshake (a handshake would deadlock the test).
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
    // 3. The main thread waits a while for the lock, but acquiring it does not mean unpoisoned.
    let (guard, recovered) = mutex.lock_or_recover_checked();
    assert!(recovered, "争用路径上的毒化必须照样被报告");
    assert_eq!(*guard, 3);
    drop(guard);
    worker.join().unwrap();
}

/// Invariant: an uncontended lock always takes the fast path. Not directly observable, so
/// this pins its precondition: it always succeeds without entering the slow path.
#[test]
fn an_uncontended_lock_takes_the_fast_path() {
    let mutex = Mutex::new(1_u32);
    for _ in 0..1000 {
        assert_eq!(*mutex.lock_or_recover(), 1);
    }
}

/// Different threads taking the same lock one after another is not re-entry.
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

/// Host-affecting read-modify-write paths must be told the lock came from poison recovery,
/// or they would write a possibly half-written state back to the DAW.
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

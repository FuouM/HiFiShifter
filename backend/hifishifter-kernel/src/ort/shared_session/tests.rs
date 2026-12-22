use super::{PoisonPolicy, SharedSession};
use crate::vocoder_ort_session::SessionBuildError;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

/// Stand-in for the global build lease: a plain mutex gives the same single-flight behaviour
/// without touching the process-wide lease that other tests use.
fn flight(lock: &Mutex<()>) -> Result<std::sync::MutexGuard<'_, ()>, SessionBuildError> {
    Ok(lock.lock().unwrap())
}

/// Invariant: N callers arriving together produce exactly one build and share one session. The
/// build takes the (fake) global lease; late arrivals reuse the result via the double check.
/// Regression: a missing double check would build N sessions, and N concurrent DirectML builds
/// hang the driver.
#[test]
fn concurrent_callers_trigger_exactly_one_build() {
    let session = SharedSession::<usize>::new("test", PoisonPolicy::Error);
    let lock = Mutex::new(());
    let builds = AtomicUsize::new(0);
    let start = Barrier::new(8);
    let results: Vec<Arc<usize>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    session
                        .get_or_build_with(
                            || flight(&lock),
                            || 0,
                            || {
                                std::thread::sleep(Duration::from_millis(60));
                                Ok(builds.fetch_add(1, Ordering::SeqCst) + 100)
                            },
                        )
                        .expect("build must succeed")
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(builds.load(Ordering::SeqCst), 1, "exactly one build");
    assert!(results.iter().all(|r| Arc::ptr_eq(r, &results[0])));
    assert_eq!(*results[0], 100);
}

/// Invariant: an existing session is returned without touching the lease (the fast path must stay
/// lock-free of the build lease, or every render would queue behind a diagnostic run).
#[test]
fn an_existing_session_is_returned_without_the_lease() {
    let session = SharedSession::<u32>::new("test", PoisonPolicy::Error);
    let first = session
        .get_or_build_with(|| Ok(()), || 0, || Ok(7))
        .unwrap();
    let second = session
        .get_or_build_with(
            || -> Result<(), SessionBuildError> { panic!("the fast path must not take the lease") },
            || 0,
            || panic!("the fast path must not build"),
        )
        .unwrap();
    assert!(Arc::ptr_eq(&first, &second));
}

/// Invariant: when the EP settings generation advances during a build, the stale result is
/// discarded and rebuilt; the installed session is the one built under the final settings.
#[test]
fn a_generation_change_mid_build_discards_the_stale_session_and_rebuilds() {
    let session = SharedSession::<usize>::new("test", PoisonPolicy::Error);
    let generation = AtomicU64::new(0);
    let builds = AtomicUsize::new(0);
    let result = session
        .get_or_build_with(
            || Ok(()),
            || generation.load(Ordering::SeqCst),
            || {
                let attempt = builds.fetch_add(1, Ordering::SeqCst) + 1;
                if attempt == 1 {
                    // The user switches device while the first build runs.
                    generation.fetch_add(1, Ordering::SeqCst);
                }
                Ok(attempt)
            },
        )
        .unwrap();
    assert_eq!(builds.load(Ordering::SeqCst), 2);
    assert_eq!(*result, 2, "the rebuilt session wins");
    // The stale session was never installed.
    let again = session
        .get_or_build_with(|| Ok(()), || 0, || panic!("already installed"))
        .unwrap();
    assert_eq!(*again, 2);
}

/// Invariant: a device that keeps changing gives up after three builds with the documented error
/// and installs nothing, so the next load starts clean.
#[test]
fn a_device_that_keeps_changing_fails_after_three_builds_and_installs_nothing() {
    let session = SharedSession::<usize>::new("test", PoisonPolicy::Error);
    let generation = AtomicU64::new(0);
    let builds = AtomicUsize::new(0);
    let error = session
        .get_or_build_with(
            || Ok(()),
            || generation.load(Ordering::SeqCst),
            || {
                generation.fetch_add(1, Ordering::SeqCst);
                Ok(builds.fetch_add(1, Ordering::SeqCst))
            },
        )
        .unwrap_err();
    assert_eq!(
        error,
        SessionBuildError::Failed("inference device kept changing during session build".into())
    );
    assert_eq!(builds.load(Ordering::SeqCst), 3);
    let fresh = session
        .get_or_build_with(|| Ok(()), || 0, || Ok(42))
        .unwrap();
    assert_eq!(*fresh, 42, "nothing stale was installed");
}

/// Invariant: shutdown cleanup and device switching never wait for a build (the container lock is
/// not held across it), and a build that finishes after a drop is still installed. Regression:
/// holding the container lock during the seconds-long build would freeze both.
#[test]
fn dropping_during_a_build_neither_blocks_nor_loses_the_build() {
    let session = SharedSession::<usize>::new("test", PoisonPolicy::Error);
    let lock = Mutex::new(());
    let builds = AtomicUsize::new(0);
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    // `Receiver` is not `Sync`; the builder thread borrows it through a mutex.
    let release_rx = Mutex::new(release_rx);
    std::thread::scope(|scope| {
        let builder = scope.spawn(|| {
            session
                .get_or_build_with(
                    || flight(&lock),
                    || 0,
                    || {
                        started_tx.send(()).unwrap();
                        release_rx.lock().unwrap().recv().unwrap();
                        Ok(builds.fetch_add(1, Ordering::SeqCst) + 1)
                    },
                )
                .unwrap()
        });
        started_rx.recv().unwrap();

        // A held container lock would spin the full ~500 ms and give up.
        let begun = Instant::now();
        session.drop_at_shutdown(log::Level::Info);
        assert!(
            begun.elapsed() < Duration::from_millis(400),
            "drop must not wait for the build"
        );
        session.reset();

        release_tx.send(()).unwrap();
        let built = builder.join().unwrap();
        assert_eq!(*built, 1);
    });
    // The finished build was installed despite the drop in the middle.
    let installed = session
        .get_or_build_with(|| Ok(()), || 0, || panic!("must be installed"))
        .unwrap();
    assert_eq!(*installed, 1);
    // Dropping afterwards empties the slot: the next load builds again.
    session.drop_at_shutdown(log::Level::Info);
    let rebuilt = session
        .get_or_build_with(|| Ok(()), || 0, || Ok(2))
        .unwrap();
    assert_eq!(*rebuilt, 2);
}

/// Invariant: a build error and a busy lease both propagate unchanged and install nothing.
#[test]
fn build_failures_and_a_busy_lease_propagate_without_poisoning_the_slot() {
    let session = SharedSession::<u32>::new("test", PoisonPolicy::Error);
    let failed = session
        .get_or_build_with(|| Ok(()), || 0, || Err("model missing".to_string()))
        .unwrap_err();
    assert_eq!(failed, SessionBuildError::Failed("model missing".into()));

    let busy = SessionBuildError::Busy {
        waited: Duration::from_secs(20),
    };
    let got = session
        .get_or_build_with(
            || -> Result<(), SessionBuildError> { Err(busy.clone()) },
            || 0,
            || panic!("no lease, no build"),
        )
        .unwrap_err();
    assert_eq!(got, busy);

    let ok = session
        .get_or_build_with(|| Ok(()), || 0, || Ok(5))
        .unwrap();
    assert_eq!(*ok, 5);
}

fn poison<T: Send + Sync>(session: &SharedSession<T>) {
    let slot = session.slot.get_or_init(|| Mutex::new(None));
    std::thread::scope(|scope| {
        let _ = scope
            .spawn(|| {
                let _guard = slot.lock().unwrap();
                panic!("poison the container lock");
            })
            .join();
    });
    assert!(slot.is_poisoned());
}

/// Each model keeps its own poison policy: FCPE / NSF fail the load, HNSEP recovers the guard.
#[test]
fn the_poison_policy_decides_between_an_error_and_recovery() {
    let strict = SharedSession::<u32>::new("test", PoisonPolicy::Error);
    poison(&strict);
    let error = strict
        .get_or_build_with(|| Ok(()), || 0, || Ok(1))
        .unwrap_err();
    assert!(
        matches!(&error, SessionBuildError::Failed(text) if text.starts_with("SHARED_SESSION lock poisoned")),
        "{error}"
    );

    let lenient = SharedSession::<u32>::new("test", PoisonPolicy::Recover);
    poison(&lenient);
    let session = lenient
        .get_or_build_with(|| Ok(()), || 0, || Ok(1))
        .unwrap();
    assert_eq!(*session, 1);
}

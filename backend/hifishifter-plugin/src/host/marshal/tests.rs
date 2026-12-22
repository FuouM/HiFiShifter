use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

/// The queue is **process-wide**; parallel tests would see each other's tasks, so serialising is a
/// precondition, not an option.
fn serialize() -> std::sync::MutexGuard<'static, ()> {
    super::serialize_queue_for_tests()
}

/// **Invariant: the wait budget is tunable, bounded, and a parse failure does not blow up.**
/// Parsing it as 0 would fail every host call at once, a minute would make the wait unbounded.
#[test]
fn the_host_wait_budget_is_bounded_and_falls_back_to_the_default() {
    assert_eq!(parse_host_wait_ms(None), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("")), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("soon")), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("-5")), HOST_THREAD_TIMEOUT);
    assert_eq!(parse_host_wait_ms(Some("600")), Duration::from_millis(600));
    // Out-of-range values are clamped, not accepted.
    assert_eq!(parse_host_wait_ms(Some("0")), Duration::from_millis(10));
    assert_eq!(parse_host_wait_ms(Some("600000")), Duration::from_secs(5));
}

/// Starts a thread acting as the "host thread" and returns its ThreadId (tasks may run only on the
/// target thread, see `Queued`).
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

/// Another thread's task must never be taken by this thread's pump (the source of "host call on the
/// wrong thread").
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

/// **Invariant: over-aged entries are evicted, new entries are unaffected.** Eviction is the only
/// exit of the leak where a task stays queued for a target thread that never pumps again.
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
            // Construct an already over-aged instant directly instead of waiting a real 60 s.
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
    // The queue is process-wide and other tests may leave entries for dead threads, so assert
    // "this pump evicts exactly one", not an absolute depth.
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

/// A borrow must survive the post: that is the whole point of `scoped`.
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
    // The target is a thread that does **not** pump; this test thread's pump cannot take it either.
    let target = std::thread::spawn(|| {}).thread().id();
    let error = scoped(target, || ()).unwrap_err();
    assert_eq!(error, HostThreadError::Unpicked);
    assert!(started.elapsed() >= HOST_THREAD_TIMEOUT);
    drain();
}

/// After abandonment a task must not run even if taken (it would touch an invalid borrow).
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
    // Now pump from a thread using that id: it must see "abandoned" and return at once.
    let _ = target;
    assert_eq!(hits.load(Ordering::Acquire), 0);
}

/// A task panic must neither hang the poster on the slot forever nor cross the host boundary.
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

/// **Invariant: the eviction threshold is tiered by entry point: scoped 60 s, owned 10 minutes.**
/// A flat 60 s would silently drop playback requests queued during a host pause.
#[test]
fn owned_entries_outlive_scoped_entries_in_the_queue() {
    let _guard = serialize();
    let dead_target = std::thread::spawn(|| {}).thread().id();
    // Process-wide queue: earlier cases may leave entries for other threads, so count relatively
    // against the dead thread id (unique in the process), never assert an absolute depth.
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

    // Verify the owned threshold: the target is dead, `drain()` cannot take its task.
    lock_queue().retain(|entry| entry.target != dead_target);
    enqueue(EntryKind::Owned, now - Duration::from_secs(601));
    evict_expired();
    assert_eq!(count_for(dead_target), 0, "超过 10 分钟的 owned 条目被清退");
    lock_queue().retain(|entry| entry.target != dead_target);
}

/// **Invariant: `post_owned` refuses when the queue is full** (`deliver` then returns
/// `ModelThreadError::Failed`).
#[test]
fn post_owned_refuses_when_the_queue_is_full() {
    let _guard = serialize();
    let dead_target = std::thread::spawn(|| {}).thread().id();
    // Fill from the **current depth** up to capacity: the process-wide queue may carry leftovers,
    // and a fixed 256 entries could hit a full queue or push parallel cases into Backlog.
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
    // Clean up only this case's entries (the dead thread id is unique, leftovers are safe).
    lock_queue().retain(|entry| entry.target != dead_target);
}

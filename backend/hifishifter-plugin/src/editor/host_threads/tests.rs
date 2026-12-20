use super::*;
use std::sync::mpsc;
use std::time::Duration;

/// The queue is process-level state, so parallel cases see each other's jobs. Shares the global
/// lock with the marshal tests (two module-local locks would be no lock at all).
fn serialize() -> std::sync::MutexGuard<'static, ()> {
    crate::host::marshal::serialize_queue_for_tests()
}

/// A finished thread: its id is still valid but no pump will take jobs.
fn a_thread_that_never_pumps() -> ThreadId {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = sender.send(std::thread::current().id());
    })
    .join()
    .unwrap();
    receiver.recv().unwrap()
}

/// Spawns a thread playing the model thread; it pumps the queue until `stop`.
fn a_pumping_thread() -> (ThreadId, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (sender, receiver) = mpsc::sync_channel(1);
    let worker_stop = stop.clone();
    std::thread::spawn(move || {
        let _ = sender.send(std::thread::current().id());
        while !worker_stop.load(Ordering::Acquire) {
            crate::host::marshal::pump();
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    (receiver.recv().unwrap(), stop)
}

/// Invariant: when the target thread never returns to our code the outcome is "queued" (not an
/// error); the request runs on the host's next model callback.
#[test]
fn a_request_for_a_thread_that_never_pumps_stays_queued() {
    let _guard = serialize();
    let target = a_thread_that_never_pumps();
    let outcome: Result<u32, ModelThreadError> = deliver(target, || 7_u32);
    assert_eq!(outcome, Err(ModelThreadError::Queued));
}

/// When the target is the current thread the job runs inline, with no queue and no wait.
#[test]
fn a_request_on_the_current_thread_runs_inline() {
    let _guard = serialize();
    let outcome = deliver(std::thread::current().id(), || 11_u32);
    assert_eq!(outcome, Ok(11));
}

/// When the target thread pumps, delivery completes on the spot (the normal host callback shape).
#[test]
fn a_request_is_picked_up_when_the_target_thread_pumps() {
    let _guard = serialize();
    let (target, stop) = a_pumping_thread();
    let outcome = deliver(target, || 13_u32);
    stop.store(true, Ordering::Release);
    assert_eq!(outcome, Ok(13));
}

/// Invariant: supersession is scoped to one endpoint (`PlaybackEndpoint`), and a position request
/// does not supersede a queued transport request. The check methods live on
/// [`SupersessionDomain`] because a `PlaybackRequestHandle` cannot be built in tests.
#[test]
fn supersession_is_scoped_to_one_endpoint_and_split_by_intent() {
    let endpoint_a = Arc::new(SupersessionDomain::new());
    let endpoint_b = Arc::new(SupersessionDomain::new());
    // A takes a Start ticket; B then gets any number of deliveries.
    let ticket_a = endpoint_a.take_ticket(&PlaybackRequest::Start);
    for _ in 0..3 {
        let _ = endpoint_b.take_ticket(&PlaybackRequest::StopAtPosition(0.0));
    }
    assert!(
        endpoint_a.ticket_is_current(&PlaybackRequest::Start, ticket_a),
        "另一个票据域的新票不得使本域排队请求失效"
    );
    // Same-domain transport intent: a newer ticket supersedes the old one.
    let _newer = endpoint_a.take_ticket(&PlaybackRequest::StopAtPosition(1.0));
    assert!(
        !endpoint_a.ticket_is_current(&PlaybackRequest::Start, ticket_a),
        "同域内后到的传输请求必须作废先到的"
    );
    // The position intent is independent: a SetPosition ticket does not void a queued
    // StopAtPosition (stop, then seek: both must happen).
    let stop_ticket = endpoint_a.take_ticket(&PlaybackRequest::StopAtPosition(2.0));
    let _seek = endpoint_a.take_ticket(&PlaybackRequest::SetPosition(3.0));
    assert!(
        endpoint_a.ticket_is_current(&PlaybackRequest::StopAtPosition(2.0), stop_ticket),
        "定位请求不得作废排队中的停止"
    );
    // Position requests still supersede each other (the latest click is the current intent).
    let seek_ticket = endpoint_a.take_ticket(&PlaybackRequest::SetPosition(3.0));
    let _newer_seek = endpoint_a.take_ticket(&PlaybackRequest::SetPosition(4.0));
    assert!(
        !endpoint_a.ticket_is_current(&PlaybackRequest::SetPosition(3.0), seek_ticket),
        "同域内后到的定位请求必须作废先到的"
    );
}

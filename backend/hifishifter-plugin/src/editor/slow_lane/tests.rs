use super::*;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Makes the lane reply without doing the work, for the duration of a test.
static PASSTHROUGH: AtomicBool = AtomicBool::new(false);

pub(crate) fn passthrough() -> bool {
    PASSTHROUGH.load(Ordering::Acquire)
}

/// Enables passthrough and returns a guard; restored when the case ends (even on panic).
pub(crate) struct Passthrough;

impl Passthrough {
    pub(crate) fn enable() -> Self {
        PASSTHROUGH.store(true, Ordering::Release);
        Self
    }
}

impl Drop for Passthrough {
    fn drop(&mut self) {
        PASSTHROUGH.store(false, Ordering::Release);
    }
}

fn fake_sink() -> (UiSink, std::sync::mpsc::Receiver<Value>) {
    let (reply, receiver) = std::sync::mpsc::channel();
    let (events, event_receiver) = std::sync::mpsc::sync_channel(64);
    // Unused in tests, but keep the receiver alive or every send fails.
    std::mem::forget(event_receiver);
    (
        UiSink {
            view_id: "test-view".into(),
            reply,
            events,
            closed: Arc::new(AtomicBool::new(false)),
        },
        receiver,
    )
}

/// **Invariant: one task gets exactly one reply, shaped exactly like the actor's.**
#[test]
fn a_task_replies_exactly_once_with_the_actor_protocol() {
    let lane = Lane::new().expect("车道线程必须能启动");
    let (sink, replies) = fake_sink();
    lane.submit(SlowTask {
        id: 7,
        command: "run_vocoder_benchmark".into(),
        sink: Some(sink),
        work: Box::new(|| Ok(json!({"cpuMedianMs": 1.0}))),
        commit: None,
    })
    .expect("submit");
    let reply = replies
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("reply");
    assert_eq!(reply["version"], 1);
    assert_eq!(reply["viewId"], "test-view");
    assert_eq!(reply["id"], 7);
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["value"]["cpuMedianMs"], 1.0);
    assert!(
        replies
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err(),
        "一条任务只能有一条回执"
    );
}

/// **Invariant: failures reply too, with a classification.** Without a reply the caller can
/// only time out, which cannot tell "task failed" from "plugin hung".
#[test]
fn a_failing_task_replies_with_a_classified_error() {
    let lane = Lane::new().expect("车道线程必须能启动");
    let (sink, replies) = fake_sink();
    lane.submit(SlowTask {
        id: 8,
        command: "run_vocoder_benchmark".into(),
        sink: Some(sink),
        work: Box::new(|| Err("model file missing".to_string())),
        commit: None,
    })
    .expect("submit");
    let reply = replies
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("reply");
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["error"], "model file missing");
    assert_eq!(reply["errorKind"], "transient");
    assert!(reply["errorCode"].is_null(), "非终态错误不带协议码");
}

/// **Invariant: a panic neither takes down the host nor swallows the reply.**
#[test]
fn a_panicking_task_still_replies_and_the_lane_survives() {
    let lane = Lane::new().expect("车道线程必须能启动");
    let (sink, replies) = fake_sink();
    lane.submit(SlowTask {
        id: 9,
        command: "run_vocoder_benchmark".into(),
        sink: Some(sink),
        work: Box::new(|| panic!("driver exploded")),
        commit: None,
    })
    .expect("submit");
    let reply = replies
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("reply");
    assert_eq!(reply["ok"], false);
    assert!(reply["error"]
        .as_str()
        .unwrap_or_default()
        .contains("panicked"));

    let (sink, replies) = fake_sink();
    lane.submit(SlowTask {
        id: 10,
        command: "run_vocoder_benchmark".into(),
        sink: Some(sink),
        work: Box::new(|| Ok(json!({"ok":true}))),
        commit: None,
    })
    .expect("submit after panic");
    let reply = replies
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("reply");
    assert_eq!(reply["id"], 10);
    assert_eq!(reply["ok"], true);
}

/// **Invariant: only one task runs at a time.** Slow tasks hold process-level resources
/// (GPU / ORT sessions); running two concurrently is only slower.
#[test]
fn the_lane_runs_one_task_at_a_time() {
    let lane = Arc::new(Lane::new().expect("车道线程必须能启动"));
    let peak = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(AtomicUsize::new(0));
    let mut receivers = Vec::new();
    for id in 0..3u64 {
        let (sink, replies) = fake_sink();
        receivers.push(replies);
        let peak = peak.clone();
        let live = live.clone();
        lane.submit(SlowTask {
            id,
            command: "run_vocoder_benchmark".into(),
            sink: Some(sink),
            work: Box::new(move || {
                let now = live.fetch_add(1, Ordering::AcqRel) + 1;
                peak.fetch_max(now, Ordering::AcqRel);
                std::thread::sleep(std::time::Duration::from_millis(20));
                live.fetch_sub(1, Ordering::AcqRel);
                Ok(json!({"id":id}))
            }),
            commit: None,
        })
        .expect("submit");
    }
    for replies in &receivers {
        replies
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("reply");
    }
    assert_eq!(peak.load(Ordering::Acquire), 1, "车道必须串行执行");
}

/// **Invariant: a full queue answers at once with the actionable sentence, not a timeout.**
#[test]
fn a_full_lane_is_refused_with_an_actionable_error() {
    let lane = Lane::new().expect("车道线程必须能启动");
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(gate_rx));
    // First task: hold the lane until the test releases it.
    let (sink, first) = fake_sink();
    let held = gate.clone();
    lane.submit(SlowTask {
        id: 1,
        command: "run_vocoder_benchmark".into(),
        sink: Some(sink),
        work: Box::new(move || {
            let _ = held.lock().expect("gate").recv();
            Ok(json!({}))
        }),
        commit: None,
    })
    .expect("first submit");
    // Fill until rejected: the worker may already have taken the first task, so the count
    // is timing dependent; what is pinned is that it must fill, with the actionable sentence.
    let mut blockers = Vec::new();
    let mut refused = None;
    for id in 2..=(SLOW_CAPACITY as u64 + 8) {
        let (sink, replies) = fake_sink();
        match lane.submit(SlowTask {
            id,
            command: "run_vocoder_benchmark".into(),
            sink: Some(sink),
            work: Box::new(|| Ok(json!({}))),
            commit: None,
        }) {
            Ok(()) => blockers.push(replies),
            Err(error) => {
                refused = Some(error);
                break;
            }
        }
    }
    assert_eq!(
        refused,
        Some(SLOW_BUSY.to_string()),
        "队列满时必须给出可操作的话，而不是让调用方等到超时"
    );
    // Release so the lane drains the backlog (otherwise the replies dangle).
    gate_tx.send(()).expect("release");
    let _ = first.recv_timeout(std::time::Duration::from_secs(10));
    for replies in blockers {
        let _ = replies.recv_timeout(std::time::Duration::from_secs(10));
    }
}

/// **Invariant: a closed view's reply is dropped and the lane keeps working.**
#[test]
fn a_closed_view_swallows_the_reply() {
    let lane = Lane::new().expect("车道线程必须能启动");
    let (sink, replies) = fake_sink();
    sink.closed.store(true, Ordering::Release);
    lane.submit(SlowTask {
        id: 11,
        command: "run_vocoder_benchmark".into(),
        sink: Some(sink),
        work: Box::new(|| Ok(json!({"ok":true}))),
        commit: None,
    })
    .expect("submit");
    assert!(
        replies
            .recv_timeout(std::time::Duration::from_millis(200))
            .is_err(),
        "关闭的视图不该收到回执"
    );
    // Poll (bounded) instead of asserting at once: under load a fixed window would report
    // "still in flight" as a counter leak.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while lane.snapshot()["inFlight"].as_u64() != Some(0) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(lane.snapshot()["inFlight"], 0, "回执后必须清零在途计数");
}

/// **Invariant: a commit-type slow task does not reply itself; the result goes to `commit`
/// exactly once.** The worker cannot write the timeline; the actor must re-check
/// Clip/Take/source before committing, so the worker must not hold a sink.
#[test]
fn a_commit_task_hands_the_result_back_once_without_a_direct_reply() {
    let lane = Lane::new().expect("车道线程必须能启动");
    let (committed_tx, committed_rx) = std::sync::mpsc::channel();
    lane.submit(SlowTask::commit(
        12,
        "analyze_clip_syllables".into(),
        Box::new(|| Ok(json!({"spans":[1,2]}))),
        Box::new(move |outcome| {
            committed_tx.send(outcome).expect("commit receiver");
        }),
    ))
    .expect("submit");
    let outcome = committed_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("commit");
    assert_eq!(outcome.unwrap()["spans"], json!([1, 2]));
    assert!(
        committed_rx
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err(),
        "提交型任务只能交回一次"
    );
    // Poll (bounded): the commit reply may arrive before the worker clears the in-flight
    // count; a fixed window would flake.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while lane.snapshot()["inFlight"].as_u64() != Some(0) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(lane.snapshot()["inFlight"], 0, "回执后必须清零在途计数");
}

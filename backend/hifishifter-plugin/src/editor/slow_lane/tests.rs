use super::*;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// 测试期间让车道「回执但不干活」。
static PASSTHROUGH: AtomicBool = AtomicBool::new(false);

pub(crate) fn passthrough() -> bool {
    PASSTHROUGH.load(Ordering::Acquire)
}

/// 开启透传并返回守卫：用例结束（含 panic）即恢复。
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
    // 事件通道在测试里不用，但要保住接收端，否则 sender 一 send 就失败。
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

/// **不变量：一条任务恰好一条回执，形状与 actor 完全一致。**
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

/// **不变量：失败也要回执，且带分类。**
///
/// 【为什么】调用方在等一条 promise。没有回执时它只能等超时，而超时无法区分
/// 「任务失败」与「插件卡死」。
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

/// **不变量：panic 不带走宿主进程，也不吞掉回执。**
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

/// **不变量：一次只跑一条。**
///
/// 【为什么】慢任务占的是进程级资源（GPU / ORT 会话）。并发跑两条不会更快，只会让
/// 两条都变慢，并且在内核的构建租约上互相挡。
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

/// **不变量：队列满时立刻给出可操作的话，而不是让调用方等到超时。**
#[test]
fn a_full_lane_is_refused_with_an_actionable_error() {
    let lane = Lane::new().expect("车道线程必须能启动");
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(gate_rx));
    // 第一条：占住车道，直到测试放行。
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
    // 一直填到被拒：worker 可能已经取走第一条，所以"还差几条"取决于时序，
    // 能钉住的是**必然**会满，且满的时候给的是那句可操作的话。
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
    // 放行，让车道把积压跑完（否则这些回执一直悬着）。
    gate_tx.send(()).expect("release");
    let _ = first.recv_timeout(std::time::Duration::from_secs(10));
    for replies in blockers {
        let _ = replies.recv_timeout(std::time::Duration::from_secs(10));
    }
}

/// **不变量：视图已关闭时回执被丢弃，车道继续工作。**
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
    // 【为什么不直接断言】worker 线程的启动与排队受整机负载影响：并发门禁
    // 下 200 ms 内可能还没跑完，固定窗口会把"暂时还在途"误报成"计数泄漏"。
    // 轮询到清零（有上限）才既守住不变量，又不受调度抖动影响。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while lane.snapshot()["inFlight"].as_u64() != Some(0) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(lane.snapshot()["inFlight"], 0, "回执后必须清零在途计数");
}

/// **不变量：提交型慢任务不自行回执，计算结果只交给 commit 一次。**
///
/// 【为什么这是音节分析的前置条件】worker 不能写时间线；它必须把结果送回
/// actor，让 actor 复核 Clip/Take/源之后才提交。若 worker 仍持有 sink，它就有
/// 一条绕过复核、提前回执的捷径，前端会在数据尚未落库时刷新。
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
    // 【为什么轮询而不是直接断言】commit 回执先于 worker 的在途计数清零
    // 到达是正常时序：清零发生在 worker 线程收尾时，整机负载下晚几毫秒
    // 不违反不变量。固定窗口把"暂时还在途"误报成计数泄漏（门禁实测
    // 偶发红）—— 与上一条用例同款轮询到清零（有上限）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while lane.snapshot()["inFlight"].as_u64() != Some(0) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(lane.snapshot()["inFlight"], 0, "回执后必须清零在途计数");
}

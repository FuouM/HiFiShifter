use super::*;
use std::sync::mpsc;
use std::time::Duration;

/// 队列是进程级状态（取代票据已随端点走）；用例并行会互相看见对方的任务。
/// 与 marshal 的测试**共用同一把**全局锁 —— 两族用例写同一条队列，
/// 各持一把模块内锁等于没锁（一边把队列填满，另一边撞上 Backlog）。
fn serialize() -> std::sync::MutexGuard<'static, ()> {
    crate::host::marshal::serialize_queue_for_tests()
}

/// 已经结束的线程：它的 id 仍然有效，但不会再有泵来取任务。
fn a_thread_that_never_pumps() -> ThreadId {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = sender.send(std::thread::current().id());
    })
    .join()
    .unwrap();
    receiver.recv().unwrap()
}

/// 起一个扮演模型线程的线程，并让它在 `stop` 之前一直泵队列。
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

/// **不变量：目标线程不会回到我们的代码时，结论是「已排队」。**
///
/// 【为什么钉死】这里是本次报障的现场：任务排进了一条没有泵的线程，调用方每次
/// 都拿到一个错误，而用户看到的是「播放不能用」。降级成「已排队」之后，同一个
/// 请求会在宿主下一次模型回调时真的执行。
#[test]
fn a_request_for_a_thread_that_never_pumps_stays_queued() {
    let _guard = serialize();
    let target = a_thread_that_never_pumps();
    let outcome: Result<u32, ModelThreadError> = deliver(target, || 7_u32);
    assert_eq!(outcome, Err(ModelThreadError::Queued));
}

/// 目标线程就是当前线程时**就地**执行，不排队、不等待。
#[test]
fn a_request_on_the_current_thread_runs_inline() {
    let _guard = serialize();
    let outcome = deliver(std::thread::current().id(), || 11_u32);
    assert_eq!(outcome, Ok(11));
}

/// 目标线程在泵队列时，投递**当场**完成 —— 这是宿主正常回调时的形状。
#[test]
fn a_request_is_picked_up_when_the_target_thread_pumps() {
    let _guard = serialize();
    let (target, stop) = a_pumping_thread();
    let outcome = deliver(target, || 13_u32);
    stop.store(true, Ordering::Release);
    assert_eq!(outcome, Ok(13));
}

/// **不变量：取代只在同一份票据域（= 同一个 `PlaybackEndpoint`）内生效，
/// 且定位请求不取代排队中的传输请求。**
///
/// 【为什么钉死】票据此前是进程级 static：任何一次投递（哪怕来自另一个文档）
/// 都推进全局票号，把**别的**文档排队中的请求判成「已被取代」而静默丢弃 ——
/// 用户在 A 里按了播放没反应，只是因为 B 里也动过传输。域化修掉这一半之后，
/// 剩下的那一半是**域内**的：全域一票下，排队中的 Stop 仍会被随后独立的
/// SetPosition 作废（「按了停止却不停」）。抽出 [`SupersessionDomain`] 的
/// 判定方法是为了在没有 `PlaybackRequestHandle` 的测试里钉住这三个方向的
/// 契约（句柄只能由 vendored bridge 从真实宿主接口构造）。
#[test]
fn supersession_is_scoped_to_one_endpoint_and_split_by_intent() {
    let endpoint_a = Arc::new(SupersessionDomain::new());
    let endpoint_b = Arc::new(SupersessionDomain::new());
    // A 上取一张 Start 票；B 上随后任意多次投递。
    let ticket_a = endpoint_a.take_ticket(&PlaybackRequest::Start);
    for _ in 0..3 {
        let _ = endpoint_b.take_ticket(&PlaybackRequest::StopAtPosition(0.0));
    }
    assert!(
        endpoint_a.ticket_is_current(&PlaybackRequest::Start, ticket_a),
        "另一个票据域的新票不得使本域排队请求失效"
    );
    // 同域传输意图：后到的新票取代旧票（「先播放后停止」按停止生效的机制）。
    let _newer = endpoint_a.take_ticket(&PlaybackRequest::StopAtPosition(1.0));
    assert!(
        !endpoint_a.ticket_is_current(&PlaybackRequest::Start, ticket_a),
        "同域内后到的传输请求必须作废先到的"
    );
    // 定位意图独立：SetPosition 的新票**不**作废排队中的 StopAtPosition ——
    // 「按了停止、又点了时间轴」两件事都要发生（先停、再定位）。
    let stop_ticket = endpoint_a.take_ticket(&PlaybackRequest::StopAtPosition(2.0));
    let _seek = endpoint_a.take_ticket(&PlaybackRequest::SetPosition(3.0));
    assert!(
        endpoint_a.ticket_is_current(&PlaybackRequest::StopAtPosition(2.0), stop_ticket),
        "定位请求不得作废排队中的停止"
    );
    // 同类定位请求仍互相取代（连点时间轴 = 后一次是此刻的意图）。
    let seek_ticket = endpoint_a.take_ticket(&PlaybackRequest::SetPosition(3.0));
    let _newer_seek = endpoint_a.take_ticket(&PlaybackRequest::SetPosition(4.0));
    assert!(
        !endpoint_a.ticket_is_current(&PlaybackRequest::SetPosition(3.0), seek_ticket),
        "同域内后到的定位请求必须作废先到的"
    );
}

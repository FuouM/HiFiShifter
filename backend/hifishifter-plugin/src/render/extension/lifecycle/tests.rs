use super::*;
use hifishifter_plugin_core::sync;

/// 组件终止必须让 owner 进入 closed。
///
/// 【为什么钉这一条】CLAP 的 `destroy` 只调 `component_terminated()` 这一个方法，
/// 而它是"实例销毁后会话 actor 与准备 worker 会退出"的唯一保证 —— 漏掉它每销毁
/// 一个实例就漏一条线程与它持有的全部内存，且没有任何报错。
#[test]
fn component_termination_closes_the_owner() {
    let owner = Arc::new(ExtensionOwner::default());
    assert!(!owner.is_closed());
    owner.component_terminated();
    assert!(owner.is_closed());
}

/// **不变量：阻塞式离线准备永远不在宿主回调上跑。**
///
/// 【为什么钉这一条】它是"宿主线程不许等"这条不变量在离线通路上的唯一闸门。
/// 旧实现（`prepare_offline_until`）在 `setup_processing` 里 `sleep(20ms)` 轮询到
/// 15 s，现场表现为导出时宿主整个冻住。守卫一旦被删，这条测试立刻失败 —— 而不是
/// 等下一次现场报"宿主未响应"。
#[test]
fn the_blocking_offline_prepare_refuses_a_host_callback() {
    let owner = Arc::new(ExtensionOwner::default());
    let guard = crate::host::HostCallGuard::enter("test_setup_processing");
    let started = std::time::Instant::now();
    let error = owner
        .prepare_offline_blocking(std::time::Instant::now() + OFFLINE_PREPARE_TIMEOUT)
        .unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        error.contains("must not block a host callback"),
        "宿主回调上必须直接拒绝：{error}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(50),
        "拒绝必须立刻返回，实际等了 {elapsed:?}"
    );
    drop(guard);
}

/// **不变量：离线 setup 把活交给 worker，自己立刻返回。**
///
/// 【为什么要绑一份真文档】"没有文档"的实例在两条判据上都会早退，测出来的只是
/// 空实现。这里要的是那条**真会准备**的路径：快照还没发布时，`setup_processing`
/// 必须返回"还在准备"，而不是把宿主 UI 线程占住直到快照就绪。
#[test]
fn an_offline_setup_hands_the_work_to_a_worker_instead_of_waiting() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(
        serde_json::from_value(serde_json::json!({
            "tracks": [], "clips": [], "bpm": 120, "project_sec": 0
        }))
        .unwrap(),
    );
    document.model_settled.store(true, Ordering::Release);
    let owner = Arc::new(ExtensionOwner::default());
    owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    let guard = crate::host::HostCallGuard::enter("test_setup_processing");
    let started = std::time::Instant::now();
    let error = owner.setup_processing(48_000.0, true).unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        error.contains("still running"),
        "没准备好时必须如实回报，而不是等：{error}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "离线 setup 不许在宿主线程上等合成，实际等了 {elapsed:?}"
    );
    assert!(
        owner.offline_prepare_worker.load(Ordering::Acquire),
        "拒绝之后必须有一条后台线程接着把这一轮做完"
    );
    drop(guard);
    document.close();
}

/// 激活/失活与处理开始/停止在"没有文档、没有宿主"的实例上必须全部可用。
///
/// 【为什么钉这一条】这四个入口是宿主**无条件**会调的：一个从未绑定 ARA 的
/// 普通插入也要走完它们。任何一条依赖文档的实现都会让非 ARA 宿主直接崩在
/// 生命周期回调里 —— 而那是宿主进程，不是我们的。
#[test]
fn the_lifecycle_entries_survive_an_instance_without_a_document() {
    let owner = Arc::new(ExtensionOwner::default());
    owner.setup_processing(48_000.0, false).unwrap();
    owner.component_activated();
    owner.processing_started(false);
    owner.processing_stopped();
    owner.component_deactivated();
    assert!(!owner.is_ara_bound());
    assert!(!owner.processing_pass_active());
    // 工程采样率经同一条入口落到捕获存储：`canCapture` 只认这一个来源。
    assert_eq!(owner.setup_sample_rate(), 48_000.0);
    assert!(owner.capture().status().host_ready);
}

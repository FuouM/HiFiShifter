use super::*;
use std::sync::atomic::AtomicU32;
/// **不变量：兜底只在映射唯一时成立。**
///
/// 【为什么钉死】这条兜底的全部安全性都建立在「只有一个候选」上。一旦它退化成
/// 「取最后一个」，多实例宿主里两条轨的编辑就会串在一起 —— 那是最难归因的一类
/// 数据损坏，而它的起因只是一个看起来无害的便利分支。
#[test]
fn the_fallback_binds_only_when_exactly_one_instance_is_alive() {
    assert_eq!(sole_token(&[]), Err(FallbackError::NoOwner));

    let a = Arc::new(ExtensionOwner::default());
    let b = Arc::new(ExtensionOwner::default());
    assert_eq!(
        sole_token(&[Arc::clone(&a), Arc::clone(&b)]),
        Err(FallbackError::Ambiguous(2))
    );

    let lease = RouteLease::new(&a);
    assert_eq!(sole_token(&[Arc::clone(&a)]), Ok(lease.token().to_owned()));

    // 绑定之后 owner() 立刻可用，且状态如实写成 fallback。
    let link = EditorLink::default();
    assert!(!link.is_bound());
    assert_eq!(link.route_state(), RouteState::WaitingHost);
    bind_sole_owner_with(&link, &[Arc::clone(&a)]).unwrap();
    assert!(link.is_bound());
    assert_eq!(link.route_state(), RouteState::Fallback);
    assert!(Arc::ptr_eq(&link.owner().unwrap(), &a));
}

/// **不变量：CLAP 的直连链路只绑到它自己的实例，且不经过"唯一活实例"兜底。**
///
/// 【为什么钉死】直连的全部价值是"实例与视图的映射在创建时就已知"。一旦它退化成
/// 按进程表猜，多实例宿主里两条轨的编辑会串在一起 —— 而症状只会在某个宿主的某个
/// 工程里出现。这里同时钉住"两个直连链路各自绑各自的 owner"。
#[test]
fn a_direct_link_binds_only_its_own_owner() {
    let a = Arc::new(ExtensionOwner::default());
    let b = Arc::new(ExtensionOwner::default());
    let first = EditorLink::for_owner(&a).unwrap();
    let second = EditorLink::for_owner(&b).unwrap();
    assert!(first.is_bound());
    assert_eq!(first.route_state(), RouteState::Bound);
    assert!(Arc::ptr_eq(&first.owner().unwrap(), &a));
    assert!(Arc::ptr_eq(&second.owner().unwrap(), &b));
    // 组件关闭后链路必须如实失败，而不是继续用一具尸体。
    b.component_terminated();
    assert!(second.owner().is_err());
    assert!(Arc::ptr_eq(&first.owner().unwrap(), &a));
}
/// **不变量：绑过又断开的链路报终态，而不是"还没连上"。**
///
/// 【为什么钉死】这两句话在前端是**相反**的处置：
/// - "FX editor not connected to its processor yet" = 启动窗口里的正常中间态，继续等；
/// - "FX processor closed" = 终态（协议码 2），前端据此**永久停止轮询**。
///
/// 现场（REAPER 7.8.5，2026-12-01 01:41:12）会话最后一条日志正是前一句 —— 组件
/// 已经销毁，而界面还在每 400 ms 问一次。把两者混为一谈，就是那个"终态错误被答
/// 19,056 次"的缺陷换一种形状回来。
#[test]
fn a_link_that_was_bound_reports_the_processor_closed_after_a_disconnect() {
    let owner = Arc::new(ExtensionOwner::default());
    let link = EditorLink::for_owner(&owner).unwrap();
    assert_eq!(link.route_state(), RouteState::Bound);
    // 断开：宿主销毁了处理器 / 换了组件。
    link.clear();
    assert!(!link.is_bound());
    assert_eq!(
        link.route_state(),
        RouteState::Unbound,
        "绑过又断开不是\"还在等握手\""
    );
    let error = link.owner().err().expect("断开之后必须失败");
    assert_eq!(
        error,
        crate::editor::errors::FX_PROCESSOR_CLOSED.error(),
        "断开之后必须答终态，前端才会停止轮询"
    );
    assert_eq!(crate::editor::errors::classify_error(&error), "terminal");
}

/// 从未绑定过的链路仍然答"还没连上"（可重试）。
#[test]
fn a_link_that_never_bound_stays_transient() {
    let link = EditorLink::default();
    assert_eq!(link.route_state(), RouteState::WaitingHost);
    let error = link.owner().err().expect("从未绑定也必须失败");
    assert_eq!(error, "FX editor not connected to its processor yet");
    assert_eq!(crate::editor::errors::classify_error(&error), "transient");
}

/// **不变量：CLAP 的直连链路必须进心跳表。**
///
/// 【为什么钉死】`live_links()` 是宿主主线程收尾工作（私有状态通知、宿主 Undo 收口、
/// `setDirty` 冲刷）的**唯一**名单。VST3 的链路在控制器构造时登记；CLAP 的直连链路
/// 此前漏了这一步 —— 那些工作只在 VST3 上发生，同一个编辑器窗口在两种外壳里得到
/// 不同的收尾时机。
#[test]
fn a_direct_link_is_registered_for_host_heartbeats() {
    let owner = Arc::new(ExtensionOwner::default());
    let link = EditorLink::for_owner(&owner).unwrap();
    assert!(
        live_links()
            .iter()
            .any(|candidate| Arc::ptr_eq(candidate, &link)),
        "直连链路必须出现在心跳表里"
    );
    // 重复登记不得产生第二条：同一条链路只该被收尾一次。
    link.register_heartbeat();
    assert_eq!(
        live_links()
            .iter()
            .filter(|candidate| Arc::ptr_eq(candidate, &link))
            .count(),
        1
    );
}

/// 兜底失败只记第一条，且不会把已经绑好的链路打回未绑定。
#[test]
fn a_failed_fallback_keeps_the_first_reason_and_never_unbinds() {
    let owner = Arc::new(ExtensionOwner::default());
    let lease = RouteLease::new(&owner);
    let link = EditorLink::default();
    link.note_route_failure("first".into());
    link.note_route_failure("second".into());
    assert_eq!(link.route_state(), RouteState::Unbound);
    assert_eq!(link.route_failure().as_deref(), Some("first"));
    link.bind(std::process::id() as i64, lease.token()).unwrap();
    assert_eq!(link.route_state(), RouteState::Bound);
    assert_eq!(link.route_failure(), None);
}

#[test]
fn actual_route_tokens_never_select_another_live_instance() {
    let a = Arc::new(ExtensionOwner::default());
    let b = Arc::new(ExtensionOwner::default());
    let ra = RouteLease::new(&a);
    let rb = RouteLease::new(&b);
    let la = EditorLink::default();
    let lb = EditorLink::default();
    la.bind(std::process::id() as i64, ra.token()).unwrap();
    lb.bind(std::process::id() as i64, rb.token()).unwrap();
    assert!(Arc::ptr_eq(&la.owner().unwrap(), &a));
    assert!(Arc::ptr_eq(&lb.owner().unwrap(), &b));
    assert!(la.bind(-1, rb.token()).is_err());
    assert!(Arc::ptr_eq(&la.owner().unwrap(), &a));
    drop(ra); // a仍有Arc，租约撤销必须独立起效。
    assert!(la.owner().is_err());
    assert!(Arc::ptr_eq(&lb.owner().unwrap(), &b));
    lb.clear();
    assert!(lb.owner().is_err());
}

#[repr(C)]
struct FakeHandler {
    vtbl: *const Handler2Vtbl,
    refs: AtomicU32,
    dirty: AtomicU32,
}
unsafe extern "system" fn fake_query(
    this: *mut c_void,
    _iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    unsafe {
        *out = this;
        (*this.cast::<FakeHandler>())
            .refs
            .fetch_add(1, Ordering::AcqRel);
    };
    K_RESULT_OK
}
unsafe extern "system" fn fake_add(this: *mut c_void) -> u32 {
    unsafe {
        (*this.cast::<FakeHandler>())
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }
}
unsafe extern "system" fn fake_release(this: *mut c_void) -> u32 {
    unsafe {
        (*this.cast::<FakeHandler>())
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1
    }
}
unsafe extern "system" fn fake_dirty(this: *mut c_void, value: u8) -> TResult {
    unsafe {
        if value != 0 {
            (*this.cast::<FakeHandler>())
                .dirty
                .fetch_add(1, Ordering::AcqRel);
        }
    }
    K_RESULT_OK
}
static FAKE_HANDLER_VTBL: Handler2Vtbl = Handler2Vtbl {
    base: UnknownVtbl {
        query: fake_query,
        add: fake_add,
        release: fake_release,
    },
    set_dirty: fake_dirty,
};

/// 脏标记的用例必须串行：`live_links()` / `flush_all_dirty()` 是**进程级**表，
/// 并行跑时一个用例的冲刷会把另一个用例刚标记的链路冲干净（实测表现是
/// "排空队列的路径也不得声明脏"偶发失败，且计数恰好是 1）。
fn serialize_dirty() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock_or_recover()
}

/// **关块时不再给整个工程发 `setDirty`**（本轮的收敛点）。
///
/// 【旧行为】`Undo_EndBlock2` 之前对 `live_links()` 里的**每一条**链路各发一次
/// `setDirty`：现场读数 `re-declared dirty on 105/105 link(s)`、`flushed=42/105`。
/// 它想买的是"宿主在关块那一刻把我们的组件状态写进撤销点"，而实测买到的是
/// **0 次** `getState`（`[undo] snapshot scope=document` 一条都没有、
/// `[ara] graph: … archive=1/0`）。105 次 COM 调用换不到任何数据。
///
/// 【新行为】关块只做两件事：留一份权威快照（曲线由插件自己保管）、调
/// `Undo_EndBlock2`。工程脏标记改由 `DocumentSession::note_project_dirty()` 在
/// **发布之后**声明一次，由 20 ms 心跳冲刷 —— 与关块无关。
///
/// 【为什么这条用例必须存在】少发 `setDirty` 是本轮唯一"删掉一次宿主调用"的改动；
/// 它一旦被悄悄加回去，105 次 COM 调用会跟着回来，而症状（撤销点里没有曲线）
/// 一点都不会变好。
#[test]
fn closing_a_block_no_longer_declares_dirty_for_the_whole_project() {
    let _serial = serialize_dirty();
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = std::sync::Arc::new(fixture.client());
    let undo = crate::host::undo::HostUndo::default();
    let handler = Box::new(FakeHandler {
        vtbl: &FAKE_HANDLER_VTBL,
        refs: AtomicU32::new(1),
        dirty: AtomicU32::new(0),
    });
    let pointer = (&*handler as *const FakeHandler) as *mut c_void;
    let link = std::sync::Arc::new(EditorLink::default());
    link.register_heartbeat();
    // SAFETY: pointer 指向本测试构造的 FakeHandler，本次调用期间存活。
    unsafe { link.set_component_handler(pointer) }.unwrap();

    undo.begin_group("view", false);
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    link.mark_dirty();
    undo.finish_request("view", 1);
    undo.end_group("view");
    assert!(
        fixture.calls().contains(&"undo-end".to_string()),
        "块必须真的关过，否则这条断言什么也没证明"
    );
    assert_eq!(
        handler.dirty.load(Ordering::Acquire),
        0,
        "关块路径不得再声明脏：那是每笔手势 41–105 次 COM 调用，且换不回任何数据"
    );
    // 【脏标记仍然会落地】它只是换了位置：由心跳（生产里是 20 ms 的 `host_tick`）
    // 冲刷。这里显式冲一次，证明"标记 → 冲刷"这条链本身没被删掉。
    let (flushed, _) = flush_all_dirty();
    assert!(flushed >= 1, "标记过的链路必须能被心跳冲刷掉");
    assert_eq!(handler.dirty.load(Ordering::Acquire), 1);
    // SAFETY: null 是显式清除路径。
    let _ = unsafe { link.set_component_handler(std::ptr::null_mut()) };
}

/// **回归：非宿主线程关块时，块由宿主线程排空队列那一刻关掉。**
///
/// 【为什么必须单独钉住】`Undo_EndBlock2` 只能在宿主线程调用，而块实际上是在
/// **回执线程**上关的（最后一笔请求回来时）。`HostUndoBlock::drop` 会把结束请求
/// 排进队列 —— 如果只有 `close_block` 的宿主线程分支能关块，这条路径上的块就永远
/// 开着，宿主的下一次撤销会把之后所有编辑并成一步。
#[test]
fn closing_a_block_off_the_host_thread_closes_it_when_the_queue_drains() {
    let _serial = serialize_dirty();
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = std::sync::Arc::new(fixture.client());
    let undo = std::sync::Arc::new(crate::host::undo::HostUndo::default());
    let handler = Box::new(FakeHandler {
        vtbl: &FAKE_HANDLER_VTBL,
        refs: AtomicU32::new(1),
        dirty: AtomicU32::new(0),
    });
    let pointer = (&*handler as *const FakeHandler) as *mut c_void;
    let link = std::sync::Arc::new(EditorLink::default());
    link.register_heartbeat();
    // SAFETY: pointer 指向本测试构造的 FakeHandler，本次调用期间存活。
    unsafe { link.set_component_handler(pointer) }.unwrap();

    undo.begin_group("view", false);
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    link.mark_dirty();
    // 在**别的线程**上关块：`Undo_EndBlock2` 只能在宿主线程调用，于是块进队列。
    let worker = undo.clone();
    std::thread::spawn(move || {
        worker.finish_request("view", 1);
        worker.end_group("view");
    })
    .join()
    .unwrap();
    assert!(
        !fixture.calls().contains(&"undo-end".to_string()),
        "非宿主线程上不得就地关块"
    );

    host.drain_undo_ends();
    assert!(
        fixture.calls().contains(&"undo-end".to_string()),
        "队列必须真的被排空，否则这条断言什么也没证明"
    );
    assert_eq!(
        handler.dirty.load(Ordering::Acquire),
        0,
        "排空队列的路径也不得声明脏（与就地关块同一条纪律）"
    );
    // SAFETY: null 是显式清除路径。
    let _ = unsafe { link.set_component_handler(std::ptr::null_mut()) };
}

/// **回归：冲刷覆盖**每一条**脏链路，而不是"恰好那条"。**
///
/// 【为什么】标记与冲刷曾经是两份名单（`view.route` 与 `live_links()`）。只要它们
/// 还能分叉，"标记了却没人冲"就会以偶发撤销失效的形式回来。
#[test]
fn flushing_every_dirty_link_covers_all_of_them() {
    let _serial = serialize_dirty();
    let handler_a = Box::new(FakeHandler {
        vtbl: &FAKE_HANDLER_VTBL,
        refs: AtomicU32::new(1),
        dirty: AtomicU32::new(0),
    });
    let handler_b = Box::new(FakeHandler {
        vtbl: &FAKE_HANDLER_VTBL,
        refs: AtomicU32::new(1),
        dirty: AtomicU32::new(0),
    });
    let link_a = std::sync::Arc::new(EditorLink::default());
    let link_b = std::sync::Arc::new(EditorLink::default());
    link_a.register_heartbeat();
    link_b.register_heartbeat();
    // SAFETY: 两个指针分别指向本测试构造的 FakeHandler，调用期间存活。
    unsafe {
        link_a
            .set_component_handler((&*handler_a as *const FakeHandler) as *mut c_void)
            .unwrap();
        link_b
            .set_component_handler((&*handler_b as *const FakeHandler) as *mut c_void)
            .unwrap();
    }
    link_a.mark_dirty();
    link_b.mark_dirty();
    let (flushed, links) = flush_all_dirty();
    assert!(links >= 2, "表里至少该有本用例登记的两条链路：{links}");
    assert!(flushed >= 2, "两条脏链路都必须被冲刷：{flushed}/{links}");
    assert_eq!(handler_a.dirty.load(Ordering::Acquire), 1);
    assert_eq!(handler_b.dirty.load(Ordering::Acquire), 1);
    // 幂等：再冲一次什么都不该发生。
    assert!(!link_a.flush_dirty() && !link_b.flush_dirty());
    // SAFETY: null 是显式清除路径。
    let _ = unsafe { link_a.set_component_handler(std::ptr::null_mut()) };
    let _ = unsafe { link_b.set_component_handler(std::ptr::null_mut()) };
}

/// handler查询/引用/dirty调用必须都发生在显式UI flush阶段，清理不泄漏宿主引用。
#[test]
fn component_handler_dirty_bridge_retains_and_flushes_on_ui_boundary() {
    let _serial = serialize_dirty();
    let handler = Box::new(FakeHandler {
        vtbl: &FAKE_HANDLER_VTBL,
        refs: AtomicU32::new(1),
        dirty: AtomicU32::new(0),
    });
    let pointer = (&*handler as *const FakeHandler) as *mut c_void;
    let link = EditorLink::default();
    // SAFETY: pointer 指向本测试构造的 FakeHandler，本次调用期间存活。
    unsafe { link.set_component_handler(pointer) }.unwrap();
    link.mark_dirty();
    assert_eq!(handler.dirty.load(Ordering::Acquire), 0);
    link.flush_dirty();
    assert_eq!(handler.dirty.load(Ordering::Acquire), 1);
    link.flush_dirty();
    assert_eq!(handler.dirty.load(Ordering::Acquire), 1);
    // SAFETY: null 是显式清除路径。
    let _ = unsafe { link.set_component_handler(std::ptr::null_mut()) };
    assert!(handler.refs.load(Ordering::Acquire) >= 1);
    drop(link);
    drop(handler);
}

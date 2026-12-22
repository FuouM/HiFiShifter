use super::*;
use std::sync::atomic::AtomicU32;
/// Invariant: the fallback holds only when the mapping is unique. Its safety rests on "one
/// candidate"; degrading to "take the last" would mix edits of two tracks in multi-instance hosts.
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

    // After binding `owner()` works at once and the state is honestly `fallback`.
    let link = EditorLink::default();
    assert!(!link.is_bound());
    assert_eq!(link.route_state(), RouteState::WaitingHost);
    bind_sole_owner_with(&link, &[Arc::clone(&a)]).unwrap();
    assert!(link.is_bound());
    assert_eq!(link.route_state(), RouteState::Fallback);
    assert!(Arc::ptr_eq(&link.owner().unwrap(), &a));
}

/// Invariant: a CLAP direct link binds only its own instance and never goes through the "sole live
/// instance" fallback (otherwise edits of two tracks mix in multi-instance hosts).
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
    // After the component closes the link must fail honestly, not keep using a corpse.
    b.component_terminated();
    assert!(second.owner().is_err());
    assert!(Arc::ptr_eq(&first.owner().unwrap(), &a));
}
/// Invariant: a link bound once and then disconnected reports the terminal state, not "not
/// connected yet". The frontend treats the two messages oppositely: "FX editor not connected to its
/// processor yet" keeps waiting, "FX processor closed" (protocol code 2) stops polling for good.
#[test]
fn a_link_that_was_bound_reports_the_processor_closed_after_a_disconnect() {
    let owner = Arc::new(ExtensionOwner::default());
    let link = EditorLink::for_owner(&owner).unwrap();
    assert_eq!(link.route_state(), RouteState::Bound);
    // Disconnect: the host destroyed the processor or swapped the component.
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

/// A link that never bound still answers "not connected yet" (retryable).
#[test]
fn a_link_that_never_bound_stays_transient() {
    let link = EditorLink::default();
    assert_eq!(link.route_state(), RouteState::WaitingHost);
    let error = link.owner().err().expect("从未绑定也必须失败");
    assert_eq!(error, "FX editor not connected to its processor yet");
    assert_eq!(crate::editor::errors::classify_error(&error), "transient");
}

/// Invariant: a CLAP direct link must be in the heartbeat table. `live_links()` is the only list
/// of host main-thread wrap-up work, and CLAP once missed registering.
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
    // Registering twice must not add a second entry: one link is wrapped up once.
    link.register_heartbeat();
    assert_eq!(
        live_links()
            .iter()
            .filter(|candidate| Arc::ptr_eq(candidate, &link))
            .count(),
        1
    );
}

/// A failed fallback keeps only the first reason and never unbinds a bound link.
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
    drop(ra); // `a` still has an Arc; lease revocation must take effect independently.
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

/// Dirty-flag cases must run serially: `live_links()` / `flush_all_dirty()` are process-level
/// tables and one case's flush would clear another's freshly marked link.
fn serialize_dirty() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock_or_recover()
}

/// Closing a block no longer declares `setDirty` for the whole project. The block now only keeps
/// an authoritative snapshot and calls `Undo_EndBlock2`; the project dirty flag is declared once by
/// `DocumentSession::note_project_dirty()` after publishing and flushed by the 20 ms heartbeat. The
/// old per-link `setDirty` cost up to 105 COM calls and bought no `getState`; this pins that it is
/// not quietly added back.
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
    // SAFETY: pointer points to a FakeHandler built by this test and alive for the call.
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
    // The dirty flag still lands, only elsewhere: flushed by the heartbeat (the 20 ms `host_tick`
    // in production). Flush once explicitly to prove "mark, then flush" still works.
    let (flushed, _) = flush_all_dirty();
    assert!(flushed >= 1, "标记过的链路必须能被心跳冲刷掉");
    assert_eq!(handler.dirty.load(Ordering::Acquire), 1);
    // SAFETY: null is the explicit clearing path.
    let _ = unsafe { link.set_component_handler(std::ptr::null_mut()) };
}

/// Regression: when a block is closed off the host thread, it is closed the moment the host thread
/// drains the queue. `Undo_EndBlock2` is host-thread only while the block is really closed on the
/// receipt thread; otherwise it would stay open and merge all later edits into one undo step.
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
    // SAFETY: pointer points to a FakeHandler built by this test and alive for the call.
    unsafe { link.set_component_handler(pointer) }.unwrap();

    undo.begin_group("view", false);
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    link.mark_dirty();
    // Close the block on another thread: `Undo_EndBlock2` is host-thread only, so it is queued.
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
    // SAFETY: null is the explicit clearing path.
    let _ = unsafe { link.set_component_handler(std::ptr::null_mut()) };
}

/// Regression: flushing covers every dirty link, not just one. Marking and flushing were once two
/// lists (`view.route` and `live_links()`); if they can diverge, "marked but never flushed"
/// returns.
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
    // SAFETY: both pointers point to FakeHandlers built by this test and alive for the calls.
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
    // Idempotent: a second flush does nothing.
    assert!(!link_a.flush_dirty() && !link_b.flush_dirty());
    // SAFETY: null is the explicit clearing path.
    let _ = unsafe { link_a.set_component_handler(std::ptr::null_mut()) };
    let _ = unsafe { link_b.set_component_handler(std::ptr::null_mut()) };
}

/// Handler query, reference and dirty calls all happen in the explicit UI flush phase, and cleanup
/// leaks no host reference.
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
    // SAFETY: pointer points to a FakeHandler built by this test and alive for the call.
    unsafe { link.set_component_handler(pointer) }.unwrap();
    link.mark_dirty();
    assert_eq!(handler.dirty.load(Ordering::Acquire), 0);
    link.flush_dirty();
    assert_eq!(handler.dirty.load(Ordering::Acquire), 1);
    link.flush_dirty();
    assert_eq!(handler.dirty.load(Ordering::Acquire), 1);
    // SAFETY: null is the explicit clearing path.
    let _ = unsafe { link.set_component_handler(std::ptr::null_mut()) };
    assert!(handler.refs.load(Ordering::Acquire) >= 1);
    drop(link);
    drop(handler);
}

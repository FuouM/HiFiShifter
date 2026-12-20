use super::*;
/// 一次多块参数提交/显式几何组只有一个原生Undo块，收尾回调期间pending仍有效。
#[test]
fn host_history_groups_chunks_and_closes_outside_mutex() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = Arc::new(HostUndo::default());
    undo.begin_group("view", false);
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    undo.begin_request("view", 2, false, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 2);
    let checked = undo.clone();
    *fixture.hook.borrow_mut() = Some((
        "undo-end".into(),
        Box::new(move || {
            assert!(checked.pending.load(Ordering::Acquire));
            assert!(
                checked.state.try_lock().is_ok(),
                "调用宿主End不能持有自身mutex"
            );
            // 【T-12】`Undo_EndBlock2` 期间 `is_closing_block()` 必须为真：宿主会
            // 同步回调 `getState`，而那时的载荷必须是**文档级**完整快照。
            // 这条判据此前只在 `HostUndo::close()`（会话销毁）里成立。
            assert!(
                checked.is_closing_block(),
                "Undo_EndBlock2 期间必须报告 closing（否则撤销点里只有实例作用域的快照）"
            );
        }),
    ));
    undo.end_group("view");
    assert!(!undo.pending.load(Ordering::Acquire));
    let calls = fixture.calls();
    assert_eq!(
        calls.iter().filter(|s| s.as_str() == "undo-begin").count(),
        1
    );
    assert_eq!(calls.iter().filter(|s| s.as_str() == "undo-end").count(), 1);
    let snapshot = host.project_history(&|| true).unwrap();
    assert_eq!(snapshot["undoDepth"], 1);
    assert!(host.history_jump(false, &|| true).unwrap());
    assert_eq!(host.project_history(&|| true).unwrap()["redoDepth"], 1);
    host.history_jump_to(1, &|| true).unwrap();
    assert_eq!(host.project_history(&|| true).unwrap()["position"], 1);
}
/// 【硬约束】`checkpoint:false` 的契约是「并入还开着的块」。没有块时必须
/// 拒绝，而不是自己开一个新块 —— 那会让这次写入变成一条独立的宿主撤销步
/// （自动交叉淡化被写成一步的根因，见 WP-3）。
#[test]
fn checkpoint_false_without_an_open_block_is_rejected() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();

    let error = undo
        .begin_request("view", 1, false, false, false, &host, &|| true)
        .unwrap_err();
    assert!(
        error.contains("checkpoint:false without an open undo block"),
        "{error}"
    );
    assert!(
        !fixture.calls().iter().any(|call| call == "undo-begin"),
        "被拒绝的请求不得开宿主撤销块"
    );
    {
        let state = undo.state.lock_or_recover();
        assert!(state.block.is_none());
        assert!(state.requests.is_empty(), "被拒绝的请求必须从在途表里移除");
        assert!(state.native_requests.is_empty());
    }

    // 开块之后同一个 checkpoint:false 才合法：并入当前块，不得再开第二个。
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    undo.begin_request("view", 2, false, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 2);
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call.as_str() == "undo-begin")
            .count(),
        1,
        "checkpoint:false 不得再开一个块"
    );
}

/// 新组必须先关掉上一笔留在空闲窗口里的块，否则两笔手势会合并成一个宿主条目。
#[test]
fn a_new_group_closes_a_lingering_idle_block() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    // 第一笔单命令编辑：没有显式组，完成后块留在 150 ms 空闲窗口里。
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    assert!(
        undo.state.lock_or_recover().block.is_some(),
        "前提：第一笔的块仍开着"
    );
    // 新参数手势：begin_group 必须先关掉旧块，再开自己的块。
    undo.begin_group("view", true);
    undo.begin_request("view", 2, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 2);
    undo.end_group("view");
    let calls = fixture.calls();
    assert_eq!(
        calls.iter().filter(|call| *call == "undo-begin").count(),
        2,
        "two gestures must be two host undo blocks"
    );
    assert_eq!(calls.iter().filter(|call| *call == "undo-end").count(), 2);
    assert_eq!(
        host.project_history(&|| true).unwrap()["undoDepth"],
        2,
        "one host entry per gesture"
    );
}

/// 插件创建的撤销条目要有真实时间；宿主自己的条目没有时间，读作 `null`（**不是 0**，
/// 否则前端 `new Date(0)` 会显示 1970 —— 这正是此前的报障）。
#[test]
fn plugin_created_entries_get_a_timestamp_and_host_entries_stay_null() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = Arc::new(HostUndo::default());

    // 宿主自带的第 0 条（"Initial state"）没有时间。
    let before = host.project_history(&|| true).unwrap();
    assert!(before["records"][0]["atMs"].is_null(), "{before}");
    assert_eq!(before["backend"], "host");

    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    undo.finish_if_idle(false);

    let after = host.project_history(&|| true).unwrap();
    // 新条目（索引 1）由本插件创建 ⇒ 有真实时间；索引 0 仍是 null。
    let created = after["records"][1]["atMs"]
        .as_u64()
        .expect("plugin entry has a time");
    assert!(created > 0, "{after}");
    assert!(after["records"][0]["atMs"].is_null(), "{after}");
}

/// 关闭UI发生在原生setter内部时，不能提前结束Undo让余下setter落到历史之外。
#[test]
fn host_history_view_close_waits_for_native_writer_but_releases_queued_actor_tail() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    undo.begin_request("view", 1, true, true, false, &host, &|| true)
        .unwrap();
    undo.release_view("view");
    assert!(undo.pending.load(Ordering::Acquire));
    assert!(!fixture.calls().contains(&"undo-end".into()));
    undo.finish_request("view", 1);
    assert!(!undo.pending.load(Ordering::Acquire));
    undo.begin_request("other", 2, true, false, false, &host, &|| true)
        .unwrap();
    undo.release_view("other");
    assert!(!undo.pending.load(Ordering::Acquire));
    assert_eq!(host.project_history(&|| true).unwrap()["undoDepth"], 2);
}
/// 宿主getState使用的flush屏障在Undo打开期间仍能执行；只有自动重推理被延后。
#[test]
fn host_history_pending_defers_automatic_apply_not_editor_commands_or_flush() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let (reply, rx) = std::sync::mpsc::channel();
    let (events, _) = std::sync::mpsc::sync_channel(32);
    let sink = crate::editor::session::UiSink {
        view_id: "history-actor".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let call = |id, command: &str, args| {
        editor
            .enqueue(crate::editor::session::UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: None,
            })
            .unwrap();
        let response: serde_json::Value = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };
    let timeline = call(1, "get_timeline_state", serde_json::json!({}));
    document
        .host_undo
        .begin_request("history-actor", 2, true, false, false, &host, &|| {
            document.is_alive()
        })
        .unwrap();
    call(
        2,
        "set_track_state",
        serde_json::json!({"trackId":timeline["tracks"][0]["id"],"volume":0.5}),
    );
    std::thread::sleep(Duration::from_millis(250));
    let state = call(3, "plugin_get_apply_state", serde_json::json!({}));
    assert_eq!(state["generation"], 1);
    assert_eq!(state["applied_generation"], 0);
    editor.flush().unwrap();
    document.host_undo.finish_request("history-actor", 2);
    assert!(document.host_undo.finish_for_history());
    assert!(!document.host_undo.pending.load(Ordering::Acquire));
    document.close();
}

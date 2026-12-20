use super::*;
/// A multi-block parameter commit / explicit geometry group yields one native undo block, and
/// `pending` stays valid during the closing callback.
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
            // T-12: `is_closing_block()` must be true during `Undo_EndBlock2`: the host calls
            // `getState` synchronously and the payload must be the **document-level** snapshot.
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
/// Hard constraint: `checkpoint:false` means "join the still-open block". With no block it
/// must reject instead of opening a new one (that would make the write a separate host undo
/// step; see WP-3).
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

    // With a block open the same checkpoint:false is legal: join it, never open a second one.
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

/// A new group must first close the block left in the idle window, or two gestures merge into
/// one host entry.
#[test]
fn a_new_group_closes_a_lingering_idle_block() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    // First single-command edit: no explicit group; the block stays in the 150 ms idle window.
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    assert!(
        undo.state.lock_or_recover().block.is_some(),
        "前提：第一笔的块仍开着"
    );
    // New parameter gesture: begin_group must close the old block before opening its own.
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

/// Plugin-created undo entries carry a real time; host entries have none and read as `null`
/// (**not 0**, or the frontend's `new Date(0)` shows 1970).
#[test]
fn plugin_created_entries_get_a_timestamp_and_host_entries_stay_null() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = Arc::new(HostUndo::default());

    // The host's own entry 0 ("Initial state") has no time.
    let before = host.project_history(&|| true).unwrap();
    assert!(before["records"][0]["atMs"].is_null(), "{before}");
    assert_eq!(before["backend"], "host");

    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    undo.finish_if_idle(false);

    let after = host.project_history(&|| true).unwrap();
    // New entry (index 1) is created by this plugin, so it has a real time; index 0 stays null.
    let created = after["records"][1]["atMs"]
        .as_u64()
        .expect("plugin entry has a time");
    assert!(created > 0, "{after}");
    assert!(after["records"][0]["atMs"].is_null(), "{after}");
}

/// Closing the UI inside a native setter must not end the undo early and leave the remaining
/// setters outside the history.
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
/// The flush barrier used by the host's getState still runs while an undo is open; only
/// automatic re-inference is deferred.
#[test]
fn host_history_pending_defers_automatic_apply_not_editor_commands_or_flush() {
    let (model, owner, _id) = crate::test_support::fixture();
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

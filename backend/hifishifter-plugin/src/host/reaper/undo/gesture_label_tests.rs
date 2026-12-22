use super::*;

/// A gesture group keeps the block open: `finish_if_idle` must not close it before the group ends.
#[test]
fn an_open_group_keeps_the_undo_block_from_closing() {
    let undo = HostUndo::default();
    undo.begin_group("view-1", false);
    undo.begin_group("view-1", false);
    undo.end_group("view-1");
    // Depth 1 left: the group is still open.
    assert!(
        !undo.state.lock_or_recover().groups.is_empty(),
        "嵌套手势只关掉一层时组必须仍然开着"
    );
    undo.end_group("view-1");
    assert!(
        undo.state.lock_or_recover().groups.is_empty(),
        "两层都关掉之后组才结束"
    );
}

/// A gesture that ends with requests in flight finishes when the last one returns.
///
/// Regression: at `end_group` the block cannot close yet, and the old code left the finish to
/// the heartbeat `tick()`, starved by the `round_robin` budget (about 500 ms for 53 chains), so
/// later writes were merged into the same block.
#[test]
fn a_gesture_that_ends_with_a_request_in_flight_closes_on_the_last_one() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    undo.begin_group("view", false);
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.begin_request("view", 2, false, false, false, &host, &|| true)
        .unwrap();
    // The gesture ends while a request is in flight: the block must stay open.
    undo.end_group("view");
    assert!(
        !fixture.calls().contains(&"undo-end".to_string()),
        "请求未回时不得关块"
    );
    undo.finish_request("view", 1);
    assert!(
        !fixture.calls().contains(&"undo-end".to_string()),
        "还有一笔在途，块必须继续开着"
    );
    undo.finish_request("view", 2);
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call.as_str() == "undo-end")
            .count(),
        1,
        "最后一笔回来必须当场收尾，不能等心跳"
    );
    assert!(!undo.pending.load(Ordering::Acquire));
}

/// Non-gesture writes keep the 150 ms idle window (a drag is not dozens of undo points).
#[test]
fn a_plain_write_keeps_the_idle_batch_window() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_writer();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    assert!(
        !fixture.calls().contains(&"undo-end".to_string()),
        "非手势写入必须留着空闲窗口，等下一笔"
    );
    undo.tick();
    assert!(
        !fixture.calls().contains(&"undo-end".to_string()),
        "窗口未到不得收尾"
    );
    std::thread::sleep(Duration::from_millis(180));
    undo.tick();
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call.as_str() == "undo-end")
            .count(),
        1,
        "窗口过后心跳必须收尾"
    );
}

/// Invariant: an undo block's lifetime has an upper bound.
///
/// The frontend deliberately sends no end when opening a group fails, so only the watchdog
/// stops the block staying open forever; its criterion must be a testable pure function.
#[test]
fn an_undo_block_outlives_its_gesture_only_up_to_a_bound() {
    let opened = Instant::now();
    // Just opened: not timed out.
    assert!(!block_overdue(opened, opened, Some(opened)));
    // Gesture pending past the idle bound: timed out (even if the block is new).
    assert!(block_overdue(
        opened + UNDO_BLOCK_MAX_IDLE,
        opened,
        Some(opened)
    ));
    // Without a gesture (plain writes) only the block's total lifetime counts.
    assert!(!block_overdue(opened + UNDO_BLOCK_MAX_IDLE, opened, None));
    assert!(block_overdue(opened + UNDO_BLOCK_MAX, opened, None));
}
/// The label attaches only to the **next block**; ending a gesture voids an unused label, so
/// an empty gesture leaves no record and no stale name for an unrelated write.
#[test]
fn a_label_is_dropped_when_the_gesture_ends_without_a_write() {
    let undo = HostUndo::default();
    undo.set_label("param_curve");
    undo.begin_group("view-1", false);
    assert_eq!(
        undo.state.lock_or_recover().label.as_deref(),
        Some("param_curve"),
        "开组期间标签必须还留着（块要等第一次写入才开）"
    );
    undo.end_group("view-1");
    assert!(
        undo.state.lock_or_recover().label.is_none(),
        "空手势结束时标签必须作废"
    );
}

/// A parameter gesture's host block must write a P_EXT anchor before `Undo_EndBlock2`.
///
/// REAPER only records project state changes (empty blocks create no entry) and a parameter
/// gesture only changes plugin state; without the anchor the host undo stack misses the step
/// (the R2.1 fix).
#[test]
fn a_parameter_gesture_writes_an_anchor_between_begin_and_end() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    undo.begin_group("view", true);
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    undo.end_group("view");
    let calls = fixture.calls();
    let begin = calls
        .iter()
        .position(|call| call == "undo-begin")
        .expect("undo-begin");
    let anchor = calls
        .iter()
        .position(|call| call.starts_with("undo-anchor:"))
        .expect("P_EXT anchor write");
    let end = calls
        .iter()
        .position(|call| call == "undo-end")
        .expect("undo-end");
    assert!(begin < anchor, "anchor must be written inside the block");
    assert!(anchor < end, "anchor must be written before EndBlock2");
}

/// Two parameter gestures: two real host entries, two anchors, the cursor advances once each.
#[test]
fn two_parameter_gestures_leave_two_host_entries() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    let before = host.undo_cursor(&|| true).expect("mock undo cursor");
    for id in 1..=2u64 {
        undo.begin_group("view", true);
        undo.begin_request("view", id, true, false, false, &host, &|| true)
            .unwrap();
        undo.finish_request("view", id);
        undo.end_group("view");
    }
    let calls = fixture.calls();
    assert_eq!(calls.iter().filter(|call| *call == "undo-begin").count(), 2);
    assert_eq!(calls.iter().filter(|call| *call == "undo-end").count(), 2);
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.starts_with("undo-anchor:"))
            .count(),
        2,
        "each gesture needs its own anchor"
    );
    let after = host.undo_cursor(&|| true).expect("mock undo cursor");
    assert!(
        after.entry > before.entry,
        "the host cursor must advance once per gesture: {before:?} -> {after:?}"
    );
    assert_eq!(host.project_history(&|| true).unwrap()["undoDepth"], 2);
}

/// A block without an anchor (a real host state edit) writes no extra P_EXT.
#[test]
fn a_non_parameter_block_does_not_write_an_anchor() {
    let fixture = crate::host::reaper::MockHost::new();
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let undo = HostUndo::default();
    undo.begin_request("view", 1, true, false, false, &host, &|| true)
        .unwrap();
    undo.finish_request("view", 1);
    undo.finish_if_idle(false);
    let calls = fixture.calls();
    assert!(
        !calls.iter().any(|call| call.starts_with("undo-anchor:")),
        "a host-state edit already creates its own undo entry"
    );
}

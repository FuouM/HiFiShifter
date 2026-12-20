use super::*;

/// 手势组必须让块一直开着：组没结束时 `finish_if_idle` 不得关块。
#[test]
fn an_open_group_keeps_the_undo_block_from_closing() {
    let undo = HostUndo::default();
    undo.begin_group("view-1", false);
    undo.begin_group("view-1", false);
    undo.end_group("view-1");
    // 深度还剩 1 ⇒ 组仍然开着。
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

/// **手势在还有在途请求时结束 ⇒ 最后一笔回来就收尾**（第五轮 P2）。
///
/// 【回归对象】`end_group` 那一刻块关不掉（请求还没回来），旧实现把收尾留给心跳里
/// 的 `tick()` —— 而 `tick()` 被 `round_robin` 的预算饿着（53 条链路轮一遍约
/// 500 ms）。用户看到的是"撤销点迟迟不出现"，而这段时间里后续写入会被并进同一个块。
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
    // 手势在请求还在飞的时候结束：块必须还开着。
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

/// 非手势写入仍然走 150 ms 空闲窗口：一次拖动不能被拆成几十个撤销点。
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

/// **不变量：撤销块的寿命有上界。**
///
/// 【为什么钉死】块的生命周期此前只由"前端有没有发 end"决定，而开组失败时前端
/// 故意不发 end —— 那块就永久开着，之后所有编辑并进同一个撤销点。看门狗是唯一
/// 的兜底，它的判据必须可测（纯函数），不能埋在 `Instant::now()` 里。
#[test]
fn an_undo_block_outlives_its_gesture_only_up_to_a_bound() {
    let opened = Instant::now();
    // 刚开：不算超时。
    assert!(!block_overdue(opened, opened, Some(opened)));
    // 手势挂着超过空闲上界：超时（哪怕块本身还很新）。
    assert!(block_overdue(
        opened + UNDO_BLOCK_MAX_IDLE,
        opened,
        Some(opened)
    ));
    // 没有手势（纯写入）时只看块的总寿命。
    assert!(!block_overdue(opened + UNDO_BLOCK_MAX_IDLE, opened, None));
    assert!(block_overdue(opened + UNDO_BLOCK_MAX, opened, None));
}
/// 标签只贴到**下一块**上；手势结束会把没用掉的标签作废。
///
/// 【为什么必须作废】标签是"这一次手势叫什么"。空手势（用户点了一下没改）
/// 不该留下撤销记录，也不该把自己的名字留给下一次无关的写入 —— 否则宿主
/// 撤销历史里会出现一条叫"参数曲线"、内容却是别的操作的记录。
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

/// 参数手势的宿主块必须在 `Undo_EndBlock2` 之前写一个 P_EXT 锚点。
///
/// 【为什么】REAPER 只认 project state 变化（空块不建档）；参数手势只改插件
/// 权威。没有这个锚点，宿主撤销栈上就没有这一笔 —— 这就是 R2.1 的修复。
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

/// 两笔参数手势 ⇒ 两个真实宿主条目、两个锚点、游标各前进一格。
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

/// 不带锚点的块（真正改宿主状态的编辑）不得多写 P_EXT。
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

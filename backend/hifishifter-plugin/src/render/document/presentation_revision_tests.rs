use super::*;
use hifishifter_plugin_core::sync;

fn pcm(version: u64) -> crate::render::source::SourcePcm {
    crate::render::source::SourcePcm {
        covered: Vec::new(),
        sample_rate: 44_100,
        planes: vec![vec![0.25, -0.25, 0.5, -0.5]],
        version,
        _reservation: None,
    }
}

/// Regression: a same-generation re-read must still advance the presentation revision.
/// `editor_audio_revision` deliberately does not advance (it would queue an identical re-render at
/// every play start), but the UI needs this one: a source back from `Revoked` to `Published`
/// should turn placeholder clips into waveforms at once.
#[test]
fn a_same_generation_reread_still_refreshes_the_presentation() {
    let document = DocumentSession::new(50_001);
    let cancelled = AtomicBool::new(false);
    let id = "ara://source".to_owned();
    document.publish_source_read_result(id.clone(), Ok(pcm(0)), &cancelled);
    let after_first = document.presentation_revision.load(Ordering::Acquire);
    assert!(after_first > 0, "首次发布必须推进呈现代次");
    document.publish_source_read_result(id.clone(), Ok(pcm(0)), &cancelled);
    assert!(
        document.presentation_revision.load(Ordering::Acquire) > after_first,
        "同代重读不得让界面停在旧投影上"
    );
    document.close();
}

/// A failure must reach the UI too: `source_read_failed` is reported at once, not at the next
/// geometry refresh.
#[test]
fn a_failed_read_also_refreshes_the_presentation() {
    let document = DocumentSession::new(50_002);
    let cancelled = AtomicBool::new(false);
    document.publish_source_read_result(
        "ara://broken".to_owned(),
        Err("sample access denied".to_owned()),
        &cancelled,
    );
    assert!(
        document.presentation_revision.load(Ordering::Acquire) > 0,
        "读取失败必须推进呈现代次，界面才能报出真因"
    );
    document.close();
}

/// An assembly publish means the content the editor should see changed: pins the class missed by
/// "advance only when `clip_ids` changes" (clip set unchanged, media identity changed).
fn document_with_one_empty_track(project_sec: f64) -> Arc<DocumentSession> {
    let document = DocumentSession::new(50_003);
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(
        serde_json::from_value(serde_json::json!({
            "tracks": [{"id": "track", "name": "t", "order": 0}],
            "clips": [],
            "bpm": 120.0,
            "project_sec": project_sec,
        }))
        .unwrap(),
    );
    document
}

#[test]
fn publishing_an_assembly_always_advances_the_presentation() {
    let document = document_with_one_empty_track(1.0);
    // No ARA model: the assembler leaves the published timeline alone and this returns at once.
    let before = document.presentation_revision.load(Ordering::Acquire);
    document.flush_pending_assembly();
    assert_eq!(
        document.presentation_revision.load(Ordering::Acquire),
        before,
        "没有脏标记时不得白跑一次呈现"
    );
    // Once the model was delivered, the same inventory refresh is a real publish.
    document.ara_model_seen.store(true, Ordering::Release);
    document.note_assembly_input_changed();
    document.flush_pending_assembly();
    assert!(
        document.presentation_revision.load(Ordering::Acquire) > before,
        "装配发布必须推进呈现代次（clip 集合没变、媒体身份变了的情形也要推进）"
    );
}

/// Regression: an empty streak is reported once when it **crosses the budget**, never repeated
/// (empty rounds are normal while dragging a clip; a lasting one deserves one readable message).
#[test]
fn a_long_empty_streak_surfaces_once() {
    let document = DocumentSession::new(50_004);
    let reports = (0..EMPTY_ROUNDS_MAX)
        .map(|_| document.note_empty_round())
        .collect::<Vec<_>>();
    assert_eq!(
        reports.iter().filter(|report| report.is_some()).count(),
        1,
        "整段空轮里只该有**一次**播报"
    );
    let streak = reports
        .last()
        .unwrap()
        .expect("最后一轮就是跨过预算的那一轮");
    assert_eq!(streak.rounds, EMPTY_ROUNDS_MAX);
    assert!(
        document.note_empty_round().is_none(),
        "说过一次之后不许刷屏"
    );
    document.close();
}

/// Once content is published the empty streak is wiped (the next one starts from zero).
#[test]
fn a_published_snapshot_clears_the_empty_streak() {
    let document = DocumentSession::new(50_005);
    for _ in 0..10 {
        assert!(document.note_empty_round().is_none());
    }
    document.clear_empty_rounds();
    assert_eq!(document.empty_rounds.load(Ordering::Acquire), 0);
    assert_eq!(document.empty_since_ms.load(Ordering::Acquire), 0);
    // Counting restarts after the reset: one empty round no longer "crosses the budget".
    assert!(document.note_empty_round().is_none());
    document.close();
}

/// Structure gate: 100 registrations produce 1 settle, and a failure backs off instead of retrying
/// at once.
#[test]
fn structure_changes_coalesce_and_failures_back_off() {
    let state = StructureGate::default();
    // Inside the coalescing window: nothing falls due.
    for _ in 0..100 {
        state.note(StructureChange::EditSession);
    }
    assert!(
        state.due().is_none(),
        "合并窗口内不得收口：批量编辑的 N 次登记只能产生一次"
    );
    // After the window: due, and the reading says what this round merged.
    std::thread::sleep(std::time::Duration::from_millis(
        StructureGate::SETTLE_MS + 10,
    ));
    let request = state.due().expect("合并窗口过后必须到期");
    assert!(!request.starved, "安静下来之后收口不该被判成饿死");
    assert_eq!(state.last_merged(), 0, "还没开始收口，读数不该被消费");
    // Single-flight: the second caller must return at once.
    let lease = state.begin().expect("第一个调用方必须拿到枚举权");
    assert!(state.begin().is_none(), "同一文档同一时刻只允许一次枚举");
    // The reading is taken at `begin`: all 100 registrations are in this round.
    assert_eq!(state.last_merged(), 100);
    assert_eq!(state.last_reasons(), "edit:100");
    drop(lease);
    // Failure: back off; `due()` must be None meanwhile (else the field self-excitation).
    let mut lease = state.begin().expect("失败之后仍可重新取得枚举权");
    lease.abort();
    assert!(state.blocked(), "失败必须进入退避窗口");
    assert!(state.due().is_none(), "退避期间不得重试");
    assert_eq!(state.failures(), 1);
    // Success: clear dirty and the failure count.
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!state.blocked(), "退避到期后必须允许重试");
    let mut lease = state.begin().expect("退避到期后必须能重试");
    lease.complete();
    assert_eq!(state.failures(), 0);
    assert!(state.due().is_none(), "成功之后不得残留待办");
}

/// Starvation protection: while the host **keeps** editing, the gate must still open once within
/// `MAX_DEFER_MS` (the field 5 s delete storm had 105 callbacks 48 ms apart, so a 60 ms window
/// never closed).
#[test]
fn the_settle_gate_fires_while_the_host_keeps_editing() {
    let state = StructureGate::default();
    let started = std::time::Instant::now();
    // Register every 10 ms for `MAX_DEFER_MS + 120 ms`.
    let budget = StructureGate::MAX_DEFER_MS + 120;
    let mut fired = Vec::new();
    while started.elapsed().as_millis() < budget as u128 {
        state.note(StructureChange::EditSession);
        if let Some(request) = state.due() {
            fired.push(request);
            // Settle once (simulating a finished round) and let the host keep "editing".
            let mut lease = state.begin().expect("同一时刻只有一个收口者");
            lease.complete();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        !fired.is_empty(),
        "宿主持续编辑时必须由饿死保护逼出至少一次收口"
    );
    assert!(
        fired.iter().all(|request| request.starved),
        "持续编辑期间的收口只可能来自饿死保护：{:?}",
        fired
    );
    assert!(
        fired[0].waited_ms >= StructureGate::MAX_DEFER_MS,
        "第一次收口必须等满 {} ms，实际 {} ms",
        StructureGate::MAX_DEFER_MS,
        fired[0].waited_ms
    );
    assert!(
        fired.len() <= 2,
        "一个 {} ms 的窗口里最多收口两次，实际 {} 次",
        budget,
        fired.len()
    );
}

/// Registration is O(1): a thousand registrations take no lock, call no host and produce no side
/// reading.
#[test]
fn noting_a_structure_change_does_no_document_work() {
    let document = DocumentSession::new(50_006);
    let before = (
        document.revision.load(Ordering::Acquire),
        document.render_epoch.load(Ordering::Acquire),
        document.ui_geometry_revision.load(Ordering::Acquire),
        document.presentation_revision.load(Ordering::Acquire),
    );
    for _ in 0..1_000 {
        document.note_structure_change(StructureChange::Inventory);
    }
    let after = (
        document.revision.load(Ordering::Acquire),
        document.render_epoch.load(Ordering::Acquire),
        document.ui_geometry_revision.load(Ordering::Acquire),
        document.presentation_revision.load(Ordering::Acquire),
    );
    assert_eq!(before, after, "登记不得推进任何文档代次");
    assert_eq!(
        document.structure.last_merged(),
        0,
        "登记不消费读数（那是收口的事）"
    );
    document.close();
}

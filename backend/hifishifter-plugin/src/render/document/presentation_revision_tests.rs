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

/// **回归：同代重读也必须推进呈现代次。**
///
/// 【为什么这条是用户报障的原形】宿主每次重新授予样本访问（起播、前台恢复、
/// 重同步）都会让插件把源重读一遍；读回来的是同一代内容，于是
/// `editor_audio_revision` 刻意**不**推进（否则每次播放开始都会排一轮输出完全
/// 相同的重渲染）。但界面要的恰恰是这一次：源从 `Revoked` 回到 `Published`，
/// 已经画成占位的 clip 应当立刻拿到波形。
///
/// 旧实现两者都不推进 ⇒ 日志里就是 "re-read the same content generation 0"
/// 之后仍然 `media ready=3 pending=2`，直到用户重新加载工程。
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

/// **失败同样要上屏。**
///
/// 源读不出来时界面必须立刻报 `source_read_failed`，而不是等下一次几何刷新 ——
/// 那段等待正是"所有 Clip 都在等宿主音频"的一部分。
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

/// **装配发布 = 编辑器该看的内容变了。**
///
/// 这里钉的是"代次只在 `clip_ids` 变化时才推进"会漏掉的那一类：clip 集合没变、
/// 媒体身份变了（占位 → 有源）。它正是粘贴后卡在"正在等待宿主完成音频分配"的形状。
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
    // 没有 ARA 模型 ⇒ 装配器按既有纪律不动已发布的时间线，本函数直接返回。
    let before = document.presentation_revision.load(Ordering::Acquire);
    document.flush_pending_assembly();
    assert_eq!(
        document.presentation_revision.load(Ordering::Acquire),
        before,
        "没有脏标记时不得白跑一次呈现"
    );
    // 模型交付过之后，同样的清单刷新就是一次真正的发布。
    document.ara_model_seen.store(true, Ordering::Release);
    document.note_assembly_input_changed();
    document.flush_pending_assembly();
    assert!(
        document.presentation_revision.load(Ordering::Acquire) > before,
        "装配发布必须推进呈现代次（clip 集合没变、媒体身份变了的情形也要推进）"
    );
}

/// 【回归】连续为空**跨过预算**才说一次；说过之后不再重复。
///
/// 空轮是常态（拖动 clip 时每几百毫秒一次），所以一个都不该留痕迹；但持续为空
/// 不是常态，10 s 之后值得让用户看见一条可读的话 —— 而且只看见一次。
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

/// 【不回归】一旦发布了内容，连续为空的账就一笔勾销（下一次重新从零开始）。
#[test]
fn a_published_snapshot_clears_the_empty_streak() {
    let document = DocumentSession::new(50_005);
    for _ in 0..10 {
        assert!(document.note_empty_round().is_none());
    }
    document.clear_empty_rounds();
    assert_eq!(document.empty_rounds.load(Ordering::Acquire), 0);
    assert_eq!(document.empty_since_ms.load(Ordering::Acquire), 0);
    // 清零之后重新开始计：单轮空不再是"跨过预算"。
    assert!(document.note_empty_round().is_none());
    document.close();
}

/// 【结构闸】100 次登记只该产生 1 次收口，且失败要退避而不是立刻重试。
#[test]
fn structure_changes_coalesce_and_failures_back_off() {
    let state = StructureGate::default();
    // 合并窗口内：一次都不该到期。
    for _ in 0..100 {
        state.note(StructureChange::EditSession);
    }
    assert!(
        state.due().is_none(),
        "合并窗口内不得收口：批量编辑的 N 次登记只能产生一次"
    );
    // 窗口过后：到期，且读数说清这一轮合并了什么。
    std::thread::sleep(std::time::Duration::from_millis(
        StructureGate::SETTLE_MS + 10,
    ));
    let request = state.due().expect("合并窗口过后必须到期");
    assert!(!request.starved, "安静下来之后收口不该被判成饿死");
    assert_eq!(state.last_merged(), 0, "还没开始收口，读数不该被消费");
    // single-flight：第二个调用方必须直接返回。
    let lease = state.begin().expect("第一个调用方必须拿到枚举权");
    assert!(state.begin().is_none(), "同一文档同一时刻只允许一次枚举");
    // 【读数在 begin 时取走】100 次登记全在这一轮里。
    assert_eq!(state.last_merged(), 100);
    assert_eq!(state.last_reasons(), "edit:100");
    drop(lease);
    // 失败：进入退避，期间 due() 必须为 None（否则就是现场那条自激）。
    let mut lease = state.begin().expect("失败之后仍可重新取得枚举权");
    lease.abort();
    assert!(state.blocked(), "失败必须进入退避窗口");
    assert!(state.due().is_none(), "退避期间不得重试");
    assert_eq!(state.failures(), 1);
    // 成功：清 dirty、清失败计数。
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!state.blocked(), "退避到期后必须允许重试");
    let mut lease = state.begin().expect("退避到期后必须能重试");
    lease.complete();
    assert_eq!(state.failures(), 0);
    assert!(state.due().is_none(), "成功之后不得残留待办");
}

/// 【饿死保护】宿主**一直**在编辑时，闸仍然必须在 `MAX_DEFER_MS` 内开一次。
///
/// 【为什么这条是必需的】只留"合并窗口过了"一个条件的话，每一笔登记都把窗口
/// 推到"从现在起 SETTLE_MS"，于是持续编辑 = 永远不收口 —— 界面停在上一份清单
/// 直到用户松手。现场那次 5 秒的删除风暴里，105 笔回调恰好落在 48 ms 间隔上，
/// 窗口 60 ms 一个都等不到。
#[test]
fn the_settle_gate_fires_while_the_host_keeps_editing() {
    let state = StructureGate::default();
    let started = std::time::Instant::now();
    // 每 10 ms 登记一次，持续 `MAX_DEFER_MS + 120 ms`。
    let budget = StructureGate::MAX_DEFER_MS + 120;
    let mut fired = Vec::new();
    while started.elapsed().as_millis() < budget as u128 {
        state.note(StructureChange::EditSession);
        if let Some(request) = state.due() {
            fired.push(request);
            // 收口一次（模拟真正做完了一轮），继续让宿主"编辑"。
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

/// 【登记是 O(1)】登记一千笔不取任何锁、不调用宿主，也不该产生任何副作用读数。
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

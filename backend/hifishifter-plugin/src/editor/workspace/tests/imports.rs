use super::*;

/// **回归：待定导入在下一轮清单/发布时必须转正，而不是永远挂着。**
///
/// 【现场原形】REAPER 里"文件 → 导入音频"：item 89 ms 就建成了，宿主发布 ARA 图
/// 要 212~299 ms。旧的回执用"这一轮图里有没有它"当完成门，于是把一个**已经成功**
/// 的写入判成失败（用户看到红色错误条），而波形请求又把"还没轮到"记成永久失败。
/// 现在回执只回答"item 在不在"，转正由这张账本负责。
#[test]
fn a_pending_import_resolves_on_the_next_publish() {
    let document = DocumentSession::new(40_101);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-1}".into(),
        source_path: "C:/audio/one.wav".into(),
        landed_track: Some("track".into()),
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    // ① 清单里还没有这条 item ⇒ 不转正（也不是失败，只是"还没轮到"）。
    assert!(
        document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .is_empty(),
        "清单里没有它的时候不许凭空造一条 clip"
    );
    // ② 清单到了 ⇒ 同一轮就对账成功，并且给出的 id 是时间线里那一条。
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-1}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    let resolved = document.resolve_pending_imports(
        &document
            .import_claims()
            .expect("the inventory is free in this test"),
    );
    assert_eq!(resolved.len(), 1, "下一轮发布必须把它转正");
    assert_eq!(resolved[0].item, "{IMPORT-1}");
    assert_eq!(resolved[0].clip_id, "ara-item-{IMPORT-1}");
    assert_eq!(resolved[0].landed_track.as_deref(), Some("track"));
    assert_eq!(resolved[0].source_path, "C:/audio/one.wav");
    document.close();
}

/// **回归：转正只发生一次。**
///
/// 【为什么这条要紧】账本如果只"报"不"划掉"，那么每一轮发布都会再发一条
/// `import_ready` —— 前端于是每次都触发一次规格化，用户勾了"导入后规格化"就会
/// 得到一串重复的增益。
#[test]
fn a_pending_import_is_dropped_once_resolved() {
    let document = DocumentSession::new(40_102);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-2}".into(),
        source_path: "C:/audio/two.wav".into(),
        landed_track: None,
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-2}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    assert_eq!(
        document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .len(),
        1
    );
    assert!(
        document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .is_empty(),
        "同一条导入不许被转正两次"
    );
    document.close();
}

/// **回归：等太久只发一次通知，绝不伪造 clip。**
///
/// 【为什么不能伪造】宿主的 Item 是用户能看见的既成事实，插件的占位来自宿主清单 ——
/// 两者都不是这条账本造的。账本能做的只有"说一声"，超出这句话的任何动作都会让
/// 时间线上出现一条宿主里并不存在的片段。
#[test]
fn a_stalled_import_never_fabricates_a_clip() {
    let document = DocumentSession::new(40_103);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-3}".into(),
        source_path: "C:/audio/three.wav".into(),
        landed_track: None,
        requested_at: std::time::Instant::now() - std::time::Duration::from_secs(61),
        rounds: 0,
        stall_reported: false,
    });
    let timeline = TimelineState::default();
    assert!(timeline.clips.is_empty());
    let stalled = document.take_stalled_imports(std::time::Duration::from_secs(60));
    assert_eq!(stalled.len(), 1, "超过 60 s 必须报一次");
    assert_eq!(stalled[0].0, "{IMPORT-3}");
    assert!(
        document
            .take_stalled_imports(std::time::Duration::from_secs(60))
            .is_empty(),
        "同一条只报一次"
    );
    assert!(
        !document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .iter()
            .any(|done| done.item == "{IMPORT-3}"),
        "没有 region 也没有清单条目时，账本不许把它转正"
    );
    document.close();
}

/// **回归：账本被持有时，对账必须跳过而不是等它。**
///
/// 【为什么这条是"永不挂死"的判据】结构修复让"对账在持锁作用域里跑"这件事不再
/// 发生（见 `ImportClaims`）。这一条保证的是**万一它又发生**：`try_lock` 把
/// "同一线程自锁"降级成"这一轮不动 + 一行 `[import] reconcile skipped`"，
/// 而不是宿主整机未响应。对账本来就是机会性的，跳过一轮没有任何语义代价。
#[test]
fn a_busy_ledger_skips_the_reconcile() {
    let document = DocumentSession::new(40_106);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-BUSY}".into(),
        source_path: "C:/audio/busy.wav".into(),
        landed_track: None,
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    let claims = document
        .import_claims()
        .expect("the inventory is free in this test");
    // 同一线程先把账本拿在手上 —— 这正是曾经把宿主卡死的形状。
    let held = document.pending_imports.lock_or_recover();
    document.publish_pending_imports(&claims);
    assert!(
        document.pending_imports.try_lock().is_err(),
        "对账不许把别人持有的账本悄悄放掉"
    );
    drop(held);
    // 放掉之后下一轮照常对账：账本还在，只是这一轮什么都没发生。
    assert!(document.resolve_pending_imports(&claims).is_empty());
    assert!(
        document.pending_import_for_source("C:/audio/busy.wav"),
        "被跳过的那一轮不许划掉任何东西"
    );
    document.close();
}

/// **回归：导入之后的两轮清单 —— 第一轮什么都不报，第二轮才转正。**
///
/// 【为什么要走 `present_host_inventory`】这是生产里的真实时序：`import_audio_item`
/// 返回时宿主清单里已经有 item，而 region 还要 200~300 ms。于是第一轮对账只能
/// 看见"清单里有、region 没有"，第二轮才看得见 region。它同时钉住两件事：
/// 第一轮**什么都不许发**（发了就是替用户画一条假的"已就绪"），第二轮**必须**转正。
#[test]
fn the_first_inventory_pass_after_an_import_reports_nothing() {
    let document = DocumentSession::new(40_105);
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    // 清单非空（否则 `present_host_inventory` 在开口就早退），但**不含**这条导入。
    let mut other = api.ui_track(&|| true).unwrap();
    other.id = "other".into();
    other.items[0].geometry.item_id = "{SOMETHING-ELSE}".into();
    let other_guid = other.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(other_guid, other);

    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-LATE}".into(),
        source_path: "C:/audio/late.wav".into(),
        landed_track: Some("track".into()),
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    let mut timeline = TimelineState::default();
    document.present_host_inventory(&mut timeline, "");
    assert!(
        document.pending_import_for_source("C:/audio/late.wav"),
        "第一轮清单里还没有它：账本必须原样留着，不许提前划掉"
    );

    // 第二轮：宿主清单到了。
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-LATE}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    document.present_host_inventory(&mut timeline, "");
    assert!(
        !document.pending_import_for_source("C:/audio/late.wav"),
        "第二轮必须转正：账本被划掉、`import_ready` 已发出"
    );
    assert!(
        timeline
            .clips
            .iter()
            .any(|clip| clip.id == "ara-item-{IMPORT-LATE}"),
        "转正之后时间线里必须有这条占位 clip"
    );
    document.close();
}

/// **回归：一次导入不许把清单函数锁死。**
///
/// 【现场原形】REAPER ARA 里"文件 → 导入音频"：item 建成几百毫秒之后宿主整体未响应，
/// Windows 记录 `AppHangB1`，状态栏同时报
/// `BackendInvokeError: … plugin_get_apply_state` —— 那是宿主线程停止泵消息 **30 s 之后**
/// 的读数，不是原因。
///
/// 【为什么这条用例必须走 `present_host_inventory`】缺陷不在对账逻辑里，而在**组合**里：
/// `present_host_inventory` 曾从 `ui_tracks.lock_or_recover()` 那一行起整段持有 guard，
/// 并在函数末尾调对账；对账为了回答"这条 item 在不在清单里"**再取一次** `ui_tracks`。
/// `std::sync::Mutex` 不可重入 ⇒ 同一线程自锁。现在两张表都是 Arc 快照
/// （见 `DocumentSession` 的字段说明），这条用例钉住"整段持有 guard"不会回来。
/// 单独调 `resolve_pending_imports` 的用例永远看不到旧缺陷 —— 这正是上一轮四条待定
/// 导入用例全绿、现场却必挂的原因。
///
/// 【为什么要一个线程加超时】自锁的表现是"永不返回"，直接调用的失败形态是整个测试
/// 进程挂死 —— 那在 CI 上只会变成一次超时，看不出是哪一条。这里把"没有返回"本身
/// 变成断言。
#[test]
fn an_import_does_not_deadlock_the_inventory_pass() {
    let document = Arc::new(DocumentSession::new(40_104));
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-LOCK}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-LOCK}".into(),
        source_path: "C:/audio/lock.wav".into(),
        landed_track: Some("track".into()),
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });

    let (done, wait) = std::sync::mpsc::channel();
    let worker = {
        let document = Arc::clone(&document);
        std::thread::spawn(move || {
            let mut timeline = TimelineState::default();
            document.present_host_inventory(&mut timeline, "");
            let _ = done.send(());
            document.close();
        })
    };
    let returned = wait.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
    // 【不 join】自锁时它会永远停在那把锁上；join 只会把失败形态重新变回"进程挂死"。
    drop(worker);
    assert!(
            returned,
            "present_host_inventory 在有待定导入时没有返回：它在自己的 ui_tracks 作用域里又取了一次同一把锁"
        );
}

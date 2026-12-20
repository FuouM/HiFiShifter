use super::*;
use hifishifter_plugin_core::sync;

/// **Regression: a pending import must be promoted at the next inventory/publish, not hang
/// forever.** The old receipt used "is it in this round's graph" as the completion gate and judged
/// a successful write as failed; now the receipt only answers "is the item there" and this ledger
/// does the promotion.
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
    // 1. The item is not in the inventory yet => not promoted (and not a failure, just "not yet").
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
    // 2. Inventory arrived => reconciled in the same round, with the timeline's own id.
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
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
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

/// **Regression: promotion happens only once.** A ledger that reports without striking out would
/// resend `import_ready` every round, repeating normalisation.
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
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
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

/// **Regression: waiting too long sends one notice and never fabricates a clip.** The ledger can
/// only say so; anything more would show a clip that does not exist in the host.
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

/// **Regression: while the ledger is held, reconciliation must skip, not wait.** `try_lock`
/// degrades a same-thread self-lock to "do nothing this round + one `[import] reconcile skipped`
/// line" instead of hanging the host. Reconciliation is opportunistic; skipping costs nothing.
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
    // Hold the ledger on the same thread first: the shape that once froze the host.
    let held = document.pending_imports.lock_or_recover();
    document.publish_pending_imports(&claims);
    assert!(
        document.pending_imports.try_lock().is_err(),
        "对账不许把别人持有的账本悄悄放掉"
    );
    drop(held);
    // After release the next round reconciles as usual: the ledger is intact.
    assert!(document.resolve_pending_imports(&claims).is_empty());
    assert!(
        document.pending_import_for_source("C:/audio/busy.wav"),
        "被跳过的那一轮不许划掉任何东西"
    );
    document.close();
}

/// **Regression: two inventory rounds after an import: round one reports nothing, round two
/// promotes.** This is the production timing (the item is in the inventory at once, the region
/// takes 200-300 ms), so it goes through `present_host_inventory`; sending anything in round one
/// would fake a "ready".
#[test]
fn the_first_inventory_pass_after_an_import_reports_nothing() {
    let document = DocumentSession::new(40_105);
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    // Non-empty inventory (else `present_host_inventory` returns early) that excludes this import.
    let mut other = api.ui_track(&|| true).unwrap();
    other.id = "other".into();
    other.items[0].geometry.item_id = "{SOMETHING-ELSE}".into();
    let other_guid = other.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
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

    // Round two: the host inventory arrived.
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-LATE}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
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

/// **Regression: an import must not lock up the inventory function.** Field case: after an audio
/// import the host stopped responding (`AppHangB1`). `present_host_inventory` once held the
/// `ui_tracks` guard for its whole body and called the reconciliation, which took `ui_tracks`
/// again (non-reentrant `Mutex` => same-thread self-lock). Both tables are Arc snapshots now. The
/// case must go through `present_host_inventory` (the bug was in the combination) and run on a
/// thread with a timeout, so "never returns" becomes an assertion.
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
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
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
    // No join: on a self-lock it would stay on that lock forever and join would hang the process.
    drop(worker);
    assert!(
            returned,
            "present_host_inventory 在有待定导入时没有返回：它在自己的 ui_tracks 作用域里又取了一次同一把锁"
        );
}

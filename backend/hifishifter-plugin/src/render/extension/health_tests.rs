//! Lock-free invariants of the health probes (`plugin_health` / `get_runtime_info`).
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/health_tests.md

use super::*;
use hifishifter_plugin_core::sync;

/// **Invariant: health probes never take the timeline lock.** A helper thread holds the lock
/// for a long time and the probe must still answer at once.
#[test]
fn the_health_snapshot_answers_while_the_timeline_is_locked() {
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    let holder = Arc::clone(&document);
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let guard = std::thread::spawn(move || {
        let _timeline = holder
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        locked_tx.send(()).unwrap();
        // Hold the lock until the main thread has timed the probe.
        let _ = release_rx.recv_timeout(std::time::Duration::from_secs(5));
    });
    locked_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("测试线程必须真的拿到时间线锁");
    let started = std::time::Instant::now();
    let snapshot = owner.health_snapshot();
    let elapsed = started.elapsed();
    let _ = release_tx.send(());
    guard.join().unwrap();
    assert_eq!(snapshot["ok"], serde_json::json!(true));
    assert!(
        elapsed < std::time::Duration::from_millis(100),
        "探活不许等时间线锁，实际等了 {elapsed:?}"
    );
    document.close();
}

/// **Invariant: probes never create an editor session** (use the read-only `existing_*`
/// entry points).
#[test]
fn the_health_snapshot_never_creates_an_editor_session() {
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    assert!(!document.editor_initialized(), "前提：会话还没创建");
    let snapshot = owner.health_snapshot();
    assert_eq!(snapshot["session_initialized"], serde_json::json!(false));
    assert!(
        !document.editor_initialized(),
        "探活一旦创建会话，启动探活就又会排在模型加载后面"
    );
    document.close();
}

use super::*;
use hifishifter_plugin_core::sync;

/// Component termination must put the owner into closed. CLAP `destroy` calls only
/// `component_terminated()`, the sole guarantee that the session actor and prepare worker exit.
#[test]
fn component_termination_closes_the_owner() {
    let owner = Arc::new(ExtensionOwner::default());
    assert!(!owner.is_closed());
    owner.component_terminated();
    assert!(owner.is_closed());
}

/// **Invariant: blocking offline preparation never runs on a host callback.** It is the only
/// gate for "host threads never wait" on the offline path (the old `prepare_offline_until`
/// polled up to 15 s inside `setup_processing` and froze the host during export).
#[test]
fn the_blocking_offline_prepare_refuses_a_host_callback() {
    let owner = Arc::new(ExtensionOwner::default());
    let guard = crate::host::HostCallGuard::enter("test_setup_processing");
    let started = std::time::Instant::now();
    let error = owner
        .prepare_offline_blocking(std::time::Instant::now() + OFFLINE_PREPARE_TIMEOUT)
        .unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        error.contains("must not block a host callback"),
        "宿主回调上必须直接拒绝：{error}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(50),
        "拒绝必须立刻返回，实际等了 {elapsed:?}"
    );
    drop(guard);
}

/// **Invariant: offline setup hands the work to a worker and returns at once.** A real
/// document is bound because a document-less instance returns early on both criteria; while
/// the snapshot is unpublished `setup_processing` must report "still preparing".
#[test]
fn an_offline_setup_hands_the_work_to_a_worker_instead_of_waiting() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(
        serde_json::from_value(serde_json::json!({
            "tracks": [], "clips": [], "bpm": 120, "project_sec": 0
        }))
        .unwrap(),
    );
    document.model_settled.store(true, Ordering::Release);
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
    let guard = crate::host::HostCallGuard::enter("test_setup_processing");
    let started = std::time::Instant::now();
    let error = owner.setup_processing(48_000.0, true).unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        error.contains("still running"),
        "没准备好时必须如实回报，而不是等：{error}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "离线 setup 不许在宿主线程上等合成，实际等了 {elapsed:?}"
    );
    assert!(
        owner.offline_prepare_worker.load(Ordering::Acquire),
        "拒绝之后必须有一条后台线程接着把这一轮做完"
    );
    drop(guard);
    document.close();
}

/// Activate/deactivate and process start/stop must all work on an instance with no document
/// and no host: hosts call these four unconditionally, even for a plain non-ARA insert.
#[test]
fn the_lifecycle_entries_survive_an_instance_without_a_document() {
    let owner = Arc::new(ExtensionOwner::default());
    owner.setup_processing(48_000.0, false).unwrap();
    owner.component_activated();
    owner.processing_started(false);
    owner.processing_stopped();
    owner.component_deactivated();
    assert!(!owner.is_ara_bound());
    assert!(!owner.processing_pass_active());
    // Project sample rate reaches the capture store via the same entry: `canCapture` accepts
    // only this source.
    assert_eq!(owner.setup_sample_rate(), 48_000.0);
    assert!(owner.capture().status().host_ready);
}

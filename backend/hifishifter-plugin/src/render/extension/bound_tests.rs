//! `bound_tests` of `render/extension.rs` (moved verbatim from an inline module; `use super::*`
//! resolves unchanged).

use super::*;
use hifishifter_plugin_core::sync::{self, DOCUMENT_TRANSACTION};

#[test]
fn an_unassigned_renderer_does_not_start_preparation_work() {
    let (model, _owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    owner.prepare();
    assert!(owner.preparation().is_none());
    let key = (&*ids[0] as *const u8) as u64;
    unsafe {
        let extension = &*raw;
        ((*extension.playbackRendererInterface)
            .addPlaybackRegion
            .unwrap())(extension.playbackRendererRef, key as *mut _);
    }
    owner.prepare();
    assert!(owner.preparation().is_some());
    owner.stop_editor();
    owner.ensure_preparation();
    assert!(owner.preparation().is_none());
    document.close();
}

#[test]
fn offline_empty_renderer_prepares_silence_without_a_periodic_worker() {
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
    owner.prepare();
    assert!(owner.preparation().is_none());
    owner
        .prepare_offline_blocking(std::time::Instant::now() + std::time::Duration::from_secs(3))
        .unwrap();
    let mut left = [9.0; 4];
    let mut right = [9.0; 4];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: each output plane has four frames.
    assert!(unsafe {
        owner.snapshots[0].copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 4)
    });
    assert_eq!(left, [0.0; 4]);
    assert_eq!(right, left);
    document.close();
}

#[test]
fn closing_preparation_releases_owner_slot_before_waiting_for_worker() {
    let owner = Arc::new(ExtensionOwner::default());
    owner.ensure_preparation();
    let queue = owner.preparation().unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    queue
        .request(Box::new(move |_| {
            entered_tx.send(()).unwrap();
            release_rx
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
            Ok(())
        }))
        .unwrap();
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .unwrap();
    let stopping = owner.clone();
    let closer = std::thread::spawn(move || stopping.stop_editor());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while !queue.is_closed() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    let closed = queue.is_closed();
    let slot_released = owner.preparation.try_lock().is_ok();
    release_tx.send(()).unwrap();
    closer.join().unwrap();
    assert!(closed, "preparation close did not start");
    assert!(
        slot_released,
        "worker exit must not wait behind its owner slot"
    );
}

/// REAPER asks getState while inserting an instance, before opening its editor.
/// Encoding already owns the document transaction and must not reacquire it
/// through the public workspace-timeline accessor.
#[test]
fn component_state_encoding_after_ready_graph_does_not_relock_transaction() {
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (model, owners, _ids) = crate::test_support::workspace_fixture();
        let document = model.session();
        document
            .write_authority_range("track", "pitch", 100, &[64.; 4], None, false)
            .unwrap();
        document.model_settled.store(true, Ordering::Release);
        started_tx.send(()).unwrap();
        let result = owners[0].encode_state();
        let _ = result_tx.send(result);
        document.close();
    });
    started_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("component-state fixture must be ready before timing the save");
    let bytes = result_rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("getState must return without relocking its own document transaction")
        .expect("encoding the bound component state must succeed");
    let mut state = crate::state_channel::EditState::default();
    state.restore(&bytes).unwrap();
    assert!(authority_curve(&state, "track", "pitch_edit").contains(&64.));
}

#[test]
fn host_tick_defers_instead_of_waiting_for_a_busy_document_transaction() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let stamp = owner.host_query_stamp().unwrap();
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let locked_document = document.clone();
    let holder = std::thread::spawn(move || {
        let _transaction = locked_document
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        held_tx.send(()).unwrap();
        let _ = release_rx.recv();
    });
    held_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let query_owner = owner.clone();
    let query = std::thread::spawn(move || {
        query_owner.refresh_host_transport_tick();
        // The tick path uses the non-waiting variant (see `try_host_query_stamp`): when the
        // transaction is held it skips this tick instead of parking on the lock.
        let deferred = query_owner.try_host_query_stamp().is_err();
        let authorized = query_owner.host_query_authorized(&stamp);
        done_tx.send((deferred, authorized)).unwrap();
    });
    let before_release = done_rx.recv_timeout(std::time::Duration::from_millis(200));
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    query.join().unwrap();
    // The second item is now true: "cannot get the transaction" answers "can a new reading round
    // start this tick", while "is this stamp still valid" is another question (its four versions
    // were read in one short transaction and someone else holding it does not make them stale).
    assert_eq!(
        before_release.expect("host UI tick must not wait for a background document transaction"),
        (true, true)
    );
    let resumed = owner.host_query_stamp().unwrap();
    assert!(owner.host_query_authorized(&resumed));
    document.close();
}

/// Reads a track's whole curve from the authority (flattened across runs). Since T2 user
/// curves live only in the sparse runs of `ParamAuthority`, so assertions must ask it.
fn authority_curve(state: &crate::state_channel::EditState, root: &str, key: &str) -> Vec<f32> {
    state
        .authority
        .root(root)
        .and_then(|authority| authority.runs.get(key))
        .map(|runs| {
            runs.iter()
                .flat_map(|run| run.values.iter().copied())
                .collect()
        })
        .unwrap_or_default()
}
/// The actual kernel PCM must follow the HFS shape; delegating only the head must not bake the
/// host tail again.
#[test]
fn owned_fade_shape_changes_kernel_pcm_and_state_roundtrip_and_undo_clears_it() {
    use hifishifter_kernel::editor::ParamHost;
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let key = (&*ids[0] as *const u8) as u64;
    {
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip = &mut timeline.as_mut().unwrap().clips[0];
        clip.start_sec = 1.;
        clip.length_sec = 1.;
        clip.takes[0].source_end_sec = 1.;
        clip.normalize_takes();
    }
    {
        let mut regions = document.regions.lock_or_recover();
        let region = regions.get_mut(&key).unwrap();
        region.start_in_playback_time = 1.;
        region.duration_in_playback_time = 1.;
        region.duration_in_modification_time = 1.;
        region.has_content_based_fade_at_head = true;
    }
    let pcm = Arc::new(super::super::source::SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.5; 44100]],
        version: 0,
        _reservation: None,
    });
    document
        .edit_sources
        .lock_or_recover()
        .insert("ara://source".into(), pcm.clone());
    document
        .sources
        .lock_or_recover()
        .insert("ara://source".into(), pcm);
    let host = crate::host::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    for (name, value) in [
        ("D_LENGTH", 1.),
        ("D_PLAYRATE", 1.),
        ("D_FADEINLEN", 0.25),
        ("D_FADEINLEN_AUTO", 0.),
        ("D_FADEOUTLEN", 0.25),
        ("D_FADEOUTLEN_AUTO", 0.),
    ] {
        host.set_value(name, value);
    }
    unsafe {
        owners[0].bind_host_adapter(host.context());
    }
    owners[0].refresh_host_transport();
    let editor = owners[0].editor_session().unwrap();
    crate::editor::session::tests::wait_for_source_files(&editor);
    let before = owners[0].encode_state().unwrap();
    let render = || {
        let input = {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            // Same as production: freeze an edit snapshot in a short transaction and hand it
            // over; passing the `lock_or_recover()` guard down would hold this non-reentrant lock
            // for the whole call (any internal read-back would self-deadlock).
            let edits = document
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .clone();
            owners[0]
                .ara_render_input(&document, &edits, true)
                .unwrap()
                .1
        };
        assert_eq!(
            input.timeline.as_ref().unwrap().clips[0].fade_out_sec,
            0.,
            "未委托tail仍归宿主，不能重复淡化"
        );
        input
            .render(Arc::new(std::sync::atomic::AtomicBool::new(false)))
            .unwrap()
            .into_snapshots()
    };
    let original = render();
    let index = 5512;
    assert!((original[0].left[index] as f64 - 0.5 * 0.5_f64.powf(0.45)).abs() < 0.001);
    let clip = editor.timeline().lock_or_recover().clips[0].id.clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &serde_json::json!({"clipId":clip,"fadeInShape":5.,"fadeInDir":0.}),
        )
        .unwrap();
    crate::host::host_edit::execute(&owners[0], plan, || document.is_alive()).unwrap();
    let updated = render();
    assert!((updated[0].left[index] as f64 - 0.25).abs() < 0.001);
    assert!((updated[0].left[index] - original[0].left[index]).abs() > 0.1);
    let saved = owners[0].encode_state().unwrap();
    let value: serde_json::Value = crate::state_codec::decode_component_state_json(&saved);
    // Assert the constant, not a literal (same as `state_channel`'s own cases): a literal would
    // silently become "the test demands the old format" at the next generation bump.
    assert_eq!(
        value["version"].as_u64(),
        Some(crate::state_channel::EditState::STATE_VERSION)
    );
    assert_eq!(value["edits"]["fades"].as_object().unwrap().len(), 1);
    owners[0].restore_state(&before).unwrap();
    assert!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .fades
            .is_empty(),
        "恢复旧无形状状态必须撤销HFS形状，不保留未来编辑"
    );
    owners[0].restore_state(&saved).unwrap();
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .fades
            .values()
            .next()
            .unwrap()
            .in_shape,
        5.
    );
    document.close();
}

/// With a host fade cache, the snapshot / live actor decoration changes automatically; the audio
/// generation does not advance and ordinary fades are no longer baked.
#[test]
fn host_fades_project_into_gui_and_refresh_without_reloading_or_baking_audio() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let first = (&*ids[0] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        let region = regions.get_mut(&first).unwrap();
        region.start_in_playback_time = 1.;
        region.duration_in_playback_time = 4.;
    }
    let host = crate::host::MockHost::new();
    unsafe {
        owners[0].bind_host_adapter(host.context());
    }
    owners[0].refresh_host_transport();
    let (response, _, _) = document.workspace_snapshot().unwrap();
    assert_eq!(response.timeline.clips[0].fade_in_sec, 0.2);
    let actor = owners[0].editor_session().unwrap();
    let (reply, rx) = std::sync::mpsc::channel();
    let (events, _) = std::sync::mpsc::sync_channel(128);
    let sink = crate::editor::session::UiSink {
        view_id: "fade-projection".into(),
        reply,
        events,
        closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let call = |command: &str| {
        actor
            .enqueue(crate::editor::session::UiRequest {
                id: 1,
                command: command.into(),
                args: serde_json::json!({}),
                sink: sink.clone(),
                link: None,
            })
            .unwrap();
        let response: serde_json::Value =
            rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };
    let initial = call("get_timeline_state");
    assert_eq!(
        initial["clips"][0]["host_fades"]["curve_mode"],
        "continuous"
    );
    assert_eq!(initial["clips"][0]["host_fades"]["in_curvature"], -0.2);
    assert_eq!(initial["clips"][0]["host_fades"]["in_s"], -0.3);
    let generation = call("plugin_get_apply_state")["generation"].clone();
    host.set_value("D_FADEINLEN", 0.75);
    owners[0].refresh_host_transport();
    host.set_value("D_FADEINDIR2_NEW", 0.65);
    owners[0].refresh_host_transport();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let timeline = call("get_timeline_state");
        let updated = (timeline["clips"][0]["fade_in_sec"].as_f64().unwrap() - 0.75).abs() < 1e-8;
        if updated {
            assert_eq!(timeline["clips"][0]["host_fades"]["in_s"], 0.65);
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let (keys, input) = {
        let _transaction = document
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        // Same: freeze a snapshot, do not hold the non-reentrant edit lock for the call.
        let edits = document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .clone();
        owners[0].ara_render_input(&document, &edits, true).unwrap()
    };
    let canonical = input.timeline.unwrap().clips[0].fade_in_sec;
    let after = call("plugin_get_apply_state")["generation"].clone();
    document.close();
    assert_eq!(after, generation);
    assert_eq!(keys, vec![first]);
    assert_eq!(canonical, 0.);
}

/// With only the editor-only entry open, the metadata of the hidden playback owners of the same
/// document must still be collected.
#[test]
fn task38b_one_editor_refresh_collects_hidden_playback_metadata() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let first = (&*ids[0] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        let region = regions.get_mut(&first).unwrap();
        region.start_in_playback_time = 1.0;
        region.duration_in_playback_time = 4.0;
    }
    let editor = Arc::new(ExtensionOwner::default());
    let raw = editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    // SAFETY: the fixture keeps the real region, document and extension; the editor entry has no
    // take of its own.
    unsafe {
        let ext = &*raw;
        for key in [&*ids[0] as *const u8, &*ids[1] as *const u8] {
            ((*ext.editorRendererInterface).addPlaybackRegion.unwrap())(
                ext.editorRendererRef,
                key.cast_mut().cast(),
            );
        }
    }
    let host = crate::host::MockHost::new();
    unsafe {
        owners[0].bind_host_adapter(host.context());
    }
    host.reset();
    editor.refresh_host_transport();
    let metadata = owners[0].host_geometry_metadata();
    let entry_metadata = editor.host_geometry_metadata();
    document.close();
    let metadata = metadata.expect("单一editor入口必须让隐藏playback的只读数据就绪");
    assert_eq!(metadata[0].region_key, first);
    assert_eq!(metadata[0].geometry.fade_in_sec, 0.2);
    assert!(entry_metadata.is_err(), "多区域editor不能冒充唯一take绑定");
}

/// Idempotent reuse on a repeated `bindDocumentToExtension` needs the read-only instance pointer
/// "bound and not closed"; after closing it must be `None` (never hand a terminated instance back).
#[test]
fn existing_binding_raw_disappears_once_the_owner_is_closed() {
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let editor = Arc::new(ExtensionOwner::default());
    assert!(
        editor.existing_binding_raw().is_none(),
        "未绑定时不得有实例指针"
    );
    editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    assert!(
        editor.existing_binding_raw().is_some(),
        "绑定后应可复用实例指针"
    );
    document.close();
    assert!(
        editor.existing_binding_raw().is_none(),
        "关闭后不得把死实例交回宿主"
    );
}

/// After the document closes the same instance must be able to rebind to a new document.
/// Regression of problem two: REAPER reuses the same instance for the same FX slot when a project
/// is reopened; rejecting "already bound" would hand null to the host and the UI would stay on
/// "waiting for host audio".
#[test]
fn an_instance_can_rebind_to_a_new_document_after_its_first_closed() {
    let (first_model, _owners, _ids) = crate::test_support::workspace_fixture();
    let first_document = first_model.session();
    let owner = Arc::new(ExtensionOwner::default());
    owner
        .bind_to_document(
            first_document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    assert_eq!(owner.rebind_generation_count(), 0, "首次绑定不算重绑");

    first_document.close();
    assert!(owner.is_closed(), "关闭后实例应当处于关闭态");

    let (second_model, _owners2, _ids2) = crate::test_support::workspace_fixture();
    let second_document = second_model.session();
    owner
        .bind_to_document(
            second_document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .expect("文档关闭后同一实例必须能重绑到新文档");

    assert_eq!(owner.rebind_generation_count(), 1, "必须记录一次重绑");
    assert!(
        !owner.is_closed(),
        "重绑成功必须解除关闭态，否则编辑器永久不可用"
    );
    assert!(
        owner.existing_binding_raw().is_some(),
        "重绑后宿主应当拿到有效的扩展实例"
    );
    assert!(owner.is_ara_bound(), "重绑后实例应当真的挂在新文档上");
}

/// After a hidden getter reentrantly closes the only GUI entry, the collection batch of that
/// entry must not continue through another live owner.
#[test]
fn task38b_hidden_getter_revokes_closed_editor_batch_before_next_renderer() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let editor = Arc::new(ExtensionOwner::default());
    let raw = editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    unsafe {
        let ext = &*raw;
        ((*ext.editorRendererInterface).addPlaybackRegion.unwrap())(
            ext.editorRendererRef,
            (&*ids[0] as *const u8).cast_mut().cast(),
        );
    }
    let host = crate::host::MockHost::new();
    unsafe {
        owners[0].bind_host_adapter(host.context());
    }
    // The assignment callback caches a "no host interface" Err early; observe only the revoked
    // read batch.
    for owner in &owners {
        owner.host_geometry.lock_or_recover().take();
    }
    host.reset();
    let weak = Arc::downgrade(&editor);
    *host.hook.borrow_mut() = Some((
        "D_LENGTH".into(),
        Box::new(move || weak.upgrade().unwrap().stop_editor()),
    ));
    editor.refresh_host_transport();
    let calls = host.calls();
    let sampled_next = owners[1].host_geometry.lock_or_recover().is_some();
    let sampled_first = owners[0].host_geometry.lock_or_recover().is_some();
    document.close();
    // Revocation is per instance and closes this entry, while another instance's enumeration may
    // run to the end. The real criteria: this entry's data must not be published, and it must not
    // carry the batch over to the next instance.
    assert!(
        calls.iter().any(|name| name == "D_LENGTH"),
        "前提：本轮必须真的发生过那次重入（否则测不到撤销）"
    );
    assert!(!sampled_first, "撤销后的第一份数据不能发布");
    assert!(!sampled_next, "入口关闭后不能继续读取另一活renderer");
}

/// A stable project only checks the version and does not re-read all markers every UI tick; a
/// fade change still refreshes.
#[test]
fn task38b_stable_geometry_skips_raw_fields_but_fade_change_and_model_refresh_do_not() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        let region = regions.get_mut(&first).unwrap();
        region.start_in_playback_time = 1.;
        region.duration_in_playback_time = 4.;
    }
    let host = crate::host::MockHost::new();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let first_metadata = owner.host_geometry_metadata().unwrap();
    host.reset();
    owner.refresh_host_transport();
    let same = owner.host_geometry_metadata().unwrap();
    let stable_calls = host.calls();
    host.set_value("D_FADEINLEN", 0.75);
    host.reset();
    owner.refresh_host_transport();
    let changed = owner.host_geometry_metadata().unwrap();
    let changed_calls = host.calls();
    host.reset();
    document.revision.fetch_add(1, Ordering::AcqRel);
    owner.refresh_host_transport();
    let model_calls = host.calls();
    document.close();
    assert_eq!(same, first_metadata);
    assert!(
        !stable_calls
            .iter()
            .any(|name| name == "count" || name == "D_FADEINLEN"),
        "稳定UI tick不能重读全量几何: {stable_calls:?}"
    );
    assert_eq!(changed[0].geometry.fade_in_sec, 0.75);
    assert!(changed_calls.iter().any(|name| name == "D_FADEINLEN"));
    assert!(
        model_calls.iter().any(|name| name == "D_FADEINLEN"),
        "相同project counter但新ARA model仍须重新核对绑定"
    );
}

/// Native getters may synchronously call the real doc.close / owner.stop / assignment callbacks,
/// so no internal lock may be held. The fourth case is assignment, not scope: the authorization
/// criterion is now this instance's assignment version (see `host_query_authorized`), so
/// document-level `scope_revision` changes no longer revoke an enumeration.
#[test]
fn task38a_owner_gate_rechecks_document_close_owner_assignment_and_model_after_transport_state() {
    for change in ["document", "owner", "assignment", "model"] {
        let (model, owners, _ids) = crate::test_support::workspace_fixture();
        let document = model.session();
        let owner = owners[0].clone();
        let host = crate::host::MockHost::new();
        unsafe {
            owner.bind_host_adapter(host.context());
        }
        host.reset();
        let weak = Arc::downgrade(&owner);
        let doc = document.clone();
        *host.hook.borrow_mut() = Some((
            "state".into(),
            Box::new(move || match change {
                "document" => doc.close(),
                "owner" => weak.upgrade().unwrap().stop_editor(),
                "assignment" => {
                    weak.upgrade()
                        .unwrap()
                        .assignment_revision
                        .fetch_add(1, Ordering::AcqRel);
                }
                _ => {
                    doc.revision.fetch_add(1, Ordering::AcqRel);
                }
            }),
        ));
        owner.refresh_host_transport();
        let calls = host.calls();
        let pose = document.clock.diagnostics()["host_position_authority"].clone();
        document.close();
        assert_eq!(
            calls,
            ["validate:ReaProject*", "state"],
            "{change}: revoked batch must not continue any getter"
        );
        assert_eq!(pose, false, "{change}: revoked result cannot publish");
    }
}

/// Only a unique real region of one owner has typed geometry; equal positions create no extra
/// identity relation.
#[test]
fn task38a_owner_geometry_requires_unique_actual_assignment_and_compatible_playback_window() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    let second = (&*ids[1] as *const u8) as u64;
    let host = crate::host::MockHost::new();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    host.reset();
    assert!(owner
        .host_geometry()
        .unwrap_err()
        .to_string()
        .contains("incompatible"));
    {
        let mut regions = document.regions.lock_or_recover();
        let region = regions.get_mut(&first).unwrap();
        region.start_in_playback_time = 1.;
        region.duration_in_playback_time = 4.;
    }
    assert_eq!(owner.host_geometry().unwrap().region_key, first);
    let raw = owner.binding.lock_or_recover().as_ref().unwrap().as_raw();
    // Playback still only has the first, but the editor's other region belongs to this owner too
    // and must not be ignored to fake uniqueness.
    unsafe {
        let ext = &*raw;
        ((*ext.editorRendererInterface).addPlaybackRegion.unwrap())(
            ext.editorRendererRef,
            second as *mut _,
        );
    }
    host.reset();
    assert!(owner
        .host_geometry()
        .unwrap_err()
        .to_string()
        .contains("exactly one"));
    assert!(host.calls().is_empty());
    unsafe {
        let ext = &*raw;
        ((*ext.editorRendererInterface).removePlaybackRegion.unwrap())(
            ext.editorRendererRef,
            second as *mut _,
        );
    }
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            second as *mut _,
        );
    }
    host.reset();
    assert!(owner
        .host_geometry()
        .unwrap_err()
        .to_string()
        .contains("exactly one"));
    assert!(host.calls().is_empty());
    unsafe {
        let ext = &*raw;
        for key in [first, second] {
            ((*ext.playbackRendererInterface)
                .removePlaybackRegion
                .unwrap())(ext.playbackRendererRef, key as *mut _);
        }
    }
    host.reset();
    assert!(owner
        .host_geometry()
        .unwrap_err()
        .to_string()
        .contains("exactly one"));
    assert!(host.calls().is_empty());
    document.close();
}

/// The fourth case is assignment, as in `task38a_owner_gate_rechecks_*`: the revocation criterion
/// is the instance-level assignment version.
#[test]
fn task38a_owner_geometry_getter_reentry_discards_closed_or_changed_assignment() {
    for change in ["document", "owner", "assignment", "model"] {
        let (model, owners, _ids) = crate::test_support::workspace_fixture();
        let document = model.session();
        let owner = owners[0].clone();
        let host = crate::host::MockHost::new();
        unsafe {
            owner.bind_host_adapter(host.context());
        }
        host.reset();
        let weak = Arc::downgrade(&owner);
        let doc = document.clone();
        *host.hook.borrow_mut() = Some((
            "D_LENGTH".into(),
            Box::new(move || match change {
                "document" => doc.close(),
                "owner" => weak.upgrade().unwrap().stop_editor(),
                "assignment" => {
                    weak.upgrade()
                        .unwrap()
                        .assignment_revision
                        .fetch_add(1, Ordering::AcqRel);
                }
                _ => {
                    doc.revision.fetch_add(1, Ordering::AcqRel);
                }
            }),
        ));
        let result = owner.host_geometry();
        let calls = host.calls();
        document.close();
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("authorization revoked"));
        assert_eq!(calls.last().unwrap(), "D_LENGTH", "{change}");
    }
}

/// The consumable copy holds only Rust data; ordinary fade changes can be re-collected in the UI,
/// and a generation change / close never returns an old value.
#[test]
fn task38a_owner_cached_geometry_is_read_only_and_revocable_without_host_calls() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        let region = regions.get_mut(&first).unwrap();
        region.start_in_playback_time = 1.;
        region.duration_in_playback_time = 4.;
    }
    let host = crate::host::MockHost::new();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    assert!(owner.host_geometry_metadata().is_err());
    owner.refresh_host_transport();
    host.reset();
    let cached = owner.host_geometry_metadata().unwrap();
    assert_eq!(cached[0].region_key, first);
    assert_eq!(cached[0].geometry.fade_in_sec, 0.2);
    assert!(host.calls().is_empty());
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                assert_eq!(owner.host_geometry_metadata().unwrap(), cached);
                assert!(owner.host_geometry().is_err());
            })
            .join()
            .unwrap();
    });
    assert!(host.calls().is_empty());
    let revision = document.revision.load(Ordering::Acquire);
    host.set_value("D_FADEINLEN", 0.75);
    owner.refresh_host_transport();
    assert_eq!(document.revision.load(Ordering::Acquire), revision);
    assert_eq!(
        owner.host_geometry_metadata().unwrap()[0]
            .geometry
            .fade_in_sec,
        0.75
    );
    document.scope_revision.fetch_add(1, Ordering::AcqRel);
    assert!(owner.host_geometry_metadata().is_err());
    document.close();
    assert!(owner.host_geometry_metadata().is_err());
    assert!(owner.host_geometry.lock_or_recover().is_none());
}

/// When two component records share an identical old source/modification identity, the restore
/// target may only be qualified by the real assignment (the regions assigned to this instance).
/// Two component payloads are built with `encode_state()` instead of old archived bytes, so the
/// contract is pinned on a shape that still exists.
#[test]
fn task34_component_state_restore_is_scoped_by_the_real_assignment() {
    let (model, owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    // Both roots use the same identity: the case where only the assignment can tell them apart.
    let identity: Vec<(String, String)> =
        vec![("shared-mod".to_string(), "ara://source".to_string())];
    *document.track_bindings.lock_or_recover() = std::collections::BTreeMap::from([
        ("track".into(), identity.clone()),
        ("b".into(), identity.clone()),
    ]);
    // Each payload writes a different curve: a track mix-up on restore shows as a value mismatch.
    document
        .write_authority_range("track", "pitch", 100, &[32.; 4], None, false)
        .unwrap();
    document
        .write_authority_range("b", "pitch", 200, &[64.; 12], None, false)
        .unwrap();
    let states = owners
        .iter()
        .map(|owner| owner.encode_state().unwrap())
        .collect::<Vec<_>>();

    // As in a host cold rebuild: stash all raw component bytes until the full graph is ready,
    // then merge into the authority at once.
    let (cold_model, cold_owners, cold_ids) = crate::test_support::workspace_fixture();
    let cold = cold_model.session();
    *cold.track_bindings.lock_or_recover() = std::collections::BTreeMap::from([
        ("track".into(), identity.clone()),
        ("b".into(), identity.clone()),
    ]);
    cold.model_settled.store(false, Ordering::Release);
    for (owner, bytes) in cold_owners.iter().zip(&states) {
        owner.restore_state(bytes).unwrap();
    }
    cold.prepare_renderers();
    let accepted = cold
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .clone();
    assert_eq!(
        authority_curve(&accepted, "track", "pitch_edit"),
        vec![32.; 4],
        "组件 A 的载荷只能落回它被分配的那条根"
    );
    assert_eq!(
        authority_curve(&accepted, "b", "pitch_edit"),
        vec![64.; 12],
        "组件 B 的曲线既不能被写进 A 的根，也不能被 A 覆盖"
    );
    assert!(accepted
        .tracks
        .iter()
        .all(|track| track.id == "track" || track.id == "b"));
    for (index, id) in ["track", "b"].into_iter().enumerate() {
        let bytes = cold_owners[index].encode_state().unwrap();
        let saved: serde_json::Value = crate::state_codec::decode_component_state_json(&bytes);
        // Single version: the component state has one generation (`EditState::STATE_VERSION`);
        // content no longer decides the version number.
        assert_eq!(
            saved["version"].as_u64(),
            Some(crate::state_channel::EditState::STATE_VERSION)
        );
        assert_eq!(saved["edits"]["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(saved["edits"]["tracks"][0]["id"], id);
        assert_eq!(saved["edits"]["bindings"].as_object().unwrap().len(), 1);
        // Each payload carries only its own root; the trim criterion can only be the assignment.
        let params = saved["edits"]["params"].as_object().unwrap();
        assert_eq!(params.len(), 1, "{saved}");
        assert!(params.contains_key(id), "{saved}");
    }
    // Really widening the same component's assignment puts two identical identities into the
    // candidate set: it can only not apply.
    let key = (&*cold_ids[1] as *const u8) as u64;
    let raw = cold_owners[0]
        .binding
        .lock_or_recover()
        .as_ref()
        .unwrap()
        .as_raw();
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            key as *mut _,
        );
    }
    let before = cold
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .revision;
    cold_owners[0].restore_state(&states[1]).unwrap();
    // No failure required: identity ambiguity should only make this restore not apply, not make
    // the host save fail; the authority keeps the original curve (two assertions below).
    assert!(
        cold_owners[0].encode_state().is_ok(),
        "身份歧义不能让保存失败"
    );
    assert_eq!(
        cold.edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .revision,
        before
    );
    assert_eq!(
        cold.edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .params["b"]
            .pitch_edit[200],
        64.
    );
    // Without a real identity it must not restore by old ordinal either; existing curves stay in
    // the authority.
    cold.track_bindings.lock_or_recover().insert(
        "track".into(),
        vec![("unknown-mod".into(), "ara://source".into())],
    );
    cold.track_bindings.lock_or_recover().insert(
        "b".into(),
        vec![("unknown-b".into(), "ara://source".into())],
    );
    cold_owners[0].restore_state(&states[1]).unwrap();
    assert!(
        cold_owners[0].encode_state().is_ok(),
        "缺身份不能让保存失败"
    );
    assert_eq!(
        cold.edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .params["b"]
            .pitch_edit[200],
        64.
    );
    cold.close();
    document.close();
}

/// Real auto-apply may accept another component/model change before computing; an old job must
/// not overwrite the new authority or a revoked output.
#[test]
fn automatic_apply_releases_the_transaction_and_rechecks_model_and_edit_versions() {
    for model_changed in [true, false] {
        let model = crate::ara::model::ModelHandle::new();
        let document = model.session();
        *document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(
            serde_json::from_value(serde_json::json!({
                "tracks":[],"clips":[],"bpm":120,"project_sec":0}))
            .unwrap(),
        );
        document.model_settled.store(true, Ordering::Release);
        let owner = Arc::new(ExtensionOwner::default());
        owner
            .bind_to_document(
                document.clone(),
                ApiGeneration::V2Final,
                ExtensionRoles::all(),
                ExtensionRoles::EDITOR_RENDERER,
                None,
            )
            .unwrap();
        // Wait for the background to drain first: the tail of `bind_to_document` queues a
        // prepare_job that publishes an empty snapshot and could land after the manual publish,
        // making this case fail intermittently. Wait for it to exit before publishing manually.
        owner.await_preparation_idle(std::time::Duration::from_secs(3));
        owner.snapshots[0]
            .publish(super::super::snapshot::PlaybackSnapshot {
                sample_rate: 44100,
                origin_sample: 0,
                left: vec![0.25; 4],
                right: vec![0.5; 4],
                covered: Vec::new(),
                _reservation: None,
            })
            .unwrap();
        let baseline = document.workspace_view().unwrap();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let result = document.apply_workspace_edits(
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            || {
                if calls.fetch_add(1, Ordering::AcqRel) == 0 {
                    assert!(
                        document.transaction.try_lock().is_ok(),
                        "冻结后必须先释放事务才能计算"
                    );
                    if model_changed {
                        document.clear_renderers();
                        // A conflict requires the input to change too (see `exit_verdict`): a
                        // model advance with an unchanged input fingerprint is host bookkeeping,
                        // not code 17.
                        document.render_facts.lock_or_recover().merge_native_fields(
                            [("item-conflict".to_string(), true, false, 0)],
                            None,
                        );
                    } else {
                        let timeline = document
                            .timeline
                            .lock_or_recover_ranked(sync::LockRank::Timeline)
                            .clone()
                            .unwrap();
                        document
                            .accept_workspace_edits(
                                0,
                                document.revision.load(Ordering::Acquire),
                                &timeline,
                                &baseline,
                            )
                            .unwrap();
                    }
                }
                true
            },
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains(if model_changed {
            "host model changed"
        } else {
            "superseded"
        }));
        assert_eq!(
            document
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .revision,
            if model_changed { 0 } else { 1 }
        );
        let mut left = [9.0; 4];
        let mut right = [9.0; 4];
        let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut bus = crate::audio_abi::AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: planes.as_mut_ptr(),
        };
        // SAFETY: both planes have four frames; only the real publisher is checked, so a
        // computed `expected` mirror cannot mask an overwrite.
        //
        // The snapshot stays readable after a host model change: `clear_renderers()` revokes the
        // render permit and invalidates the generation but does not remove the published snapshot
        // (that would make every audio block of a bound instance pure zeros). The new snapshot
        // replaces it atomically.
        let available = unsafe {
            owner.snapshots[0].copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 4)
        };
        assert!(available);
        assert_eq!(left, [0.25; 4]);
        assert_eq!(right, [0.5; 4]);
        // The path "this instance no longer renders" still clears (document close).
        document.revoke_renderers();
        let available = unsafe {
            owner.snapshots[0].copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 4)
        };
        assert!(!available);
        drop(model);
    }
}

/// Even when another thread briefly holds the model transaction, the real prepare callback must
/// return and finally publish in the background.
#[test]
fn prepare_callback_does_not_wait_for_a_model_transaction() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let sources = document.edit_sources.lock_or_recover().clone();
    *document.sources.lock_or_recover() = sources;
    owner.snapshots.iter().for_each(|snapshot| snapshot.clear());
    let held = document
        .transaction
        .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
    let (sent, received) = std::sync::mpsc::channel();
    let requesting = owner.clone();
    let caller = std::thread::spawn(move || {
        requesting.prepare();
        sent.send(()).unwrap();
    });
    let returned = received
        .recv_timeout(std::time::Duration::from_secs(3))
        .is_ok();
    drop(held);
    caller.join().unwrap();
    assert!(returned, "宿主prepare不得等待文档事务/合成");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while owner.preparation_state().0 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(
        owner.preparation_state().1.is_none(),
        "{:?}",
        owner.preparation_state()
    );
    let mut left = [9.0; 4];
    let mut right = [9.0; 4];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: each output plane has four frames.
    assert!(unsafe {
        owner.snapshots[0].copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 4)
    });
    assert_eq!(left, [0.1, 0.2, 0.3, 0.4]);
    assert_eq!(right, left);
    drop(model);
}

/// Cold restore must merge all component states first even while a running task is blocked; the
/// workers must not advance the revision track by track.
#[test]
fn cold_restores_are_merged_document_wide_before_background_jobs_start() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    let mut timeline:hifishifter_kernel::state::TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"a","name":"A","order":0},{"id":"b","name":"B","order":1}],"bpm":120,"project_sec":1,
            "clips":[{"id":"ca","name":"A","track_id":"a","start_sec":0,"length_sec":4.0/44100.0,"takes":[{"id":"ta","name":"A","source_path":"source","source_start_sec":0,"source_end_sec":4.0/44100.0}]},
                {"id":"cb","name":"B","track_id":"b","start_sec":0,"length_sec":4.0/44100.0,"takes":[{"id":"tb","name":"B","source_path":"source","source_start_sec":0,"source_end_sec":4.0/44100.0}]}]
        })).unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(timeline);
    let pcm = Arc::new(super::super::source::SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
        version: 0,
        _reservation: None,
    });
    document
        .edit_sources
        .lock_or_recover()
        .insert("source".into(), pcm.clone());
    document
        .sources
        .lock_or_recover()
        .insert("source".into(), pcm);
    *document.track_bindings.lock_or_recover() = std::collections::BTreeMap::from([
        ("a".into(), vec![("ma".into(), "source".into())]),
        ("b".into(), vec![("mb".into(), "source".into())]),
    ]);
    let identities = [Box::new(0_u8), Box::new(0_u8)];
    let mut owners = Vec::new();
    let mut gates = Vec::new();
    for (index, clip) in ["ca", "cb"].into_iter().enumerate() {
        let key = (&*identities[index] as *const u8) as u64;
        region_owners()
            .lock_or_recover()
            .register(key, document.id, index)
            .unwrap();
        document.clip_ids.lock_or_recover().insert(key, clip.into());
        document.regions.lock_or_recover().insert(
            key,
            hifishifter_ara::mapping::AraPlaybackRegion {
                audio_source_persistent_id: "source".into(),
                duration_in_modification_time: 4.0 / 44100.0,
                duration_in_playback_time: 4.0 / 44100.0,
                ..Default::default()
            },
        );
        let owner = Arc::new(ExtensionOwner::default());
        let raw = owner
            .bind_to_document(
                document.clone(),
                ApiGeneration::V2Final,
                ExtensionRoles::all(),
                ExtensionRoles::PLAYBACK_RENDERER | ExtensionRoles::EDITOR_RENDERER,
                None,
            )
            .unwrap();
        // SAFETY: identities/raw extension are kept until the doc is destroyed; this is the actual
        // host assignment entry.
        unsafe {
            let ext = &*raw;
            ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
                ext.playbackRendererRef,
                key as *mut _,
            );
        }
        let (release, gate) = std::sync::mpsc::channel();
        let (started, entered) = std::sync::mpsc::channel();
        owner
            .preparation()
            .unwrap()
            .request(Box::new(move |_| {
                started.send(()).unwrap();
                gate.recv_timeout(std::time::Duration::from_secs(3))
                    .unwrap();
                Ok(())
            }))
            .unwrap();
        entered
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        gates.push(release);
        let host = owner.assigned_timeline(&document).unwrap();
        let mut client = host.clone();
        client.tracks[0].volume = if index == 0 { 0.5 } else { 0.25 };
        let mut saved = crate::state_channel::EditState::default()
            .merge(&host, &client, 0)
            .unwrap();
        let id = if index == 0 { "a" } else { "b" };
        saved
            .reconcile(&std::collections::BTreeMap::from([(
                id.into(),
                document.track_bindings.lock_or_recover()[id].clone(),
            )]))
            .unwrap();
        owner.restore_state(&saved.encode().unwrap()).unwrap();
        owners.push(owner);
    }
    document.prepare_renderers();
    let accepted = document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .clone();
    // Release the test barrier before asserting, so a failing old implementation cannot leave
    // the real worker waiting forever.
    for gate in gates {
        gate.send(()).unwrap();
    }
    assert_eq!(
        accepted
            .tracks
            .iter()
            .find(|t| t.id == "a")
            .map(|t| t.volume),
        Some(0.5)
    );
    assert_eq!(
        accepted
            .tracks
            .iter()
            .find(|t| t.id == "b")
            .map(|t| t.volume),
        Some(0.25)
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    for owner in owners.iter() {
        while owner.preparation_state().0 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(owner.preparation_state().1.is_none());
        let mut left = [9.0; 4];
        let mut right = [9.0; 4];
        let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut bus = crate::audio_abi::AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: planes.as_mut_ptr(),
        };
        // SAFETY: two four-frame planes; guarantees a GUI-less cold restore really supplies audio,
        // not only merges the state.
        assert!(unsafe {
            owner.snapshots[0].copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 4)
        });
        for (actual, expected) in left.iter().zip([0.1, 0.2, 0.3, 0.4]) {
            assert!((*actual - expected).abs() < 1e-6);
        }
    }
    drop(model);
}

/// The actual assignment observer must use the same transaction as publishing; no check, then
/// remove, then publish an old region.
#[test]
fn native_assignment_observer_serializes_with_snapshot_publication_transaction() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    region_owners()
        .lock_or_recover()
        .register(key, document.id, 0)
        .unwrap();
    let (ready, entered) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let blocking = document.clone();
    let holder = std::thread::spawn(move || {
        let _held = blocking
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        ready.send(()).unwrap();
        let _ = released.recv_timeout(std::time::Duration::from_millis(300));
    });
    entered
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    let began = std::time::Instant::now();
    // SAFETY: the API is driven on the real model thread of the binding; other threads only hold
    // the Rust transaction and cannot bypass the bridge's thread check.
    unsafe {
        let ext = &*raw;
        ((*ext.editorRendererInterface).addPlaybackRegion.unwrap())(
            ext.editorRendererRef,
            key as *mut _,
        );
    }
    let elapsed = began.elapsed();
    let _ = release.send(());
    holder.join().unwrap();
    assert!(
        elapsed >= std::time::Duration::from_millis(150),
        "assignment不得绕开发布的文档事务"
    );
    assert_eq!(owner.assignments.lock_or_recover()[&2], [key]);
    drop(model);
}

/// The sequence preview expands only its own sequence; a repeated explicit region assignment must
/// not double the mix.
#[test]
fn editor_sequence_selection_is_expanded_and_deduplicated() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    let region_a = Box::new(0_u8);
    let region_b = Box::new(0_u8);
    let sequence = Box::new(0_u8);
    let a = (&*region_a as *const u8) as u64;
    let b = (&*region_b as *const u8) as u64;
    let seq = (&*sequence as *const u8) as u64;
    region_owners()
        .lock_or_recover()
        .register(a, document.id, 0)
        .unwrap();
    region_owners()
        .lock_or_recover()
        .register(b, document.id, 1)
        .unwrap();
    document
        .sequence_regions
        .lock_or_recover()
        .insert(seq, [a, b].into_iter().collect());
    // SAFETY: the binding, session and opaque identity all stay alive for the call.
    unsafe {
        let extension = &*raw;
        let api = &*extension.editorRendererInterface;
        api.addPlaybackRegion.unwrap()(extension.editorRendererRef, a as *mut _);
        api.addRegionSequence.unwrap()(extension.editorRendererRef, seq as *mut _);
    }
    let mut expected = vec![a, b];
    expected.sort_unstable();
    assert_eq!(owner.assigned_regions().unwrap(), expected);
    document
        .sequence_regions
        .lock_or_recover()
        .get_mut(&seq)
        .unwrap()
        .remove(&b);
    region_owners().lock_or_recover().remove(b);
    assert_eq!(owner.assigned_regions().unwrap(), [a]);
    // SAFETY: the lease keeps the interface; removing a sequence does not remove explicit regions.
    unsafe {
        let extension = &*raw;
        ((*extension.editorRendererInterface)
            .removeRegionSequence
            .unwrap())(extension.editorRendererRef, seq as *mut _);
    }
    assert_eq!(owner.assigned_regions().unwrap(), [a]);
    drop(model);
    assert!(owner.assigned_regions().is_err());
}

/// T1: one stale key must not turn the whole scope empty. The host re-sends the key of a destroyed
/// parent segment in a split; a whole-batch `resolve` made `assigned_regions` fail and the UI fell
/// back to host-inventory placeholders. The write path already uses per-key `owner_of`; the read
/// path must use the same caliber.
#[test]
fn a_stale_region_key_does_not_empty_the_scope() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER | ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    let live = Box::new(0_u8);
    let stale = Box::new(0_u8);
    let a = (&*live as *const u8) as u64;
    let dead = (&*stale as *const u8) as u64;
    region_owners()
        .lock_or_recover()
        .register(a, document.id, 0)
        .unwrap();
    // `dead` was never registered (equivalent to the host re-sending a destroyed parent's key).
    // SAFETY: the binding and opaque identity stay alive for the call.
    unsafe {
        let extension = &*raw;
        let api = &*extension.playbackRendererInterface;
        api.addPlaybackRegion.unwrap()(extension.playbackRendererRef, a as *mut _);
        api.addPlaybackRegion.unwrap()(extension.playbackRendererRef, dead as *mut _);
    }
    let scope = owner
        .assigned_scope(&document, None, false)
        .expect("一条陈旧 key 不得让整份 scope 失败");
    assert_eq!(scope.keys, vec![a], "存活的那条 key 必须留下");
    assert_eq!(owner.assigned_regions().unwrap(), vec![a]);
    document.close();
    drop(model);
}

/// T1: while this instance has not been told its assignment yet, union-semantics callers may fall
/// back to the document level; render inputs are per instance and must not derive (the same audio
/// would render twice).
#[test]
fn a_rebound_owner_derives_the_scope_without_the_assignment_observer() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER | ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    let region = Box::new(0_u8);
    let sequence = Box::new(0_u8);
    let key = (&*region as *const u8) as u64;
    let seq = (&*sequence as *const u8) as u64;
    region_owners()
        .lock_or_recover()
        .register(key, document.id, 0)
        .unwrap();
    document
        .sequence_regions
        .lock_or_recover()
        .insert(seq, [key].into_iter().collect());
    // Deliberately do not call addPlaybackRegion / addRegionSequence: the shape of "the host reused
    // the ARA graph but does not re-send assignments" on project reopen.
    let derived = owner
        .assigned_scope(&document, None, true)
        .expect("派生不得失败");
    assert_eq!(derived.keys, vec![key]);
    assert_eq!(
        derived.source,
        crate::render::extension::ScopeSource::DocumentDerived,
        "必须如实报出「这份 scope 是派生的」，界面才能给出正确的可行动提示"
    );
    // The render path must not derive: per-instance semantics.
    let audio = owner
        .assigned_scope(&document, Some(1), false)
        .expect("逐实例路径不得失败");
    assert!(audio.keys.is_empty(), "渲染输入不派生");
    assert_eq!(audio.source, crate::render::extension::ScopeSource::Empty);
    document.close();
    drop(model);
    let _ = raw;
}

/// When the companion is destroyed first, the controller lease must keep the real raw storage
/// independently.
#[test]
fn actual_document_retains_bound_storage_after_owner_is_dropped() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document,
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    drop(owner);
    let mut identity = 0_u8;
    // SAFETY: the actual model's session holds the controller lease independently; dropping the
    // owner does not free the storage.
    unsafe {
        let extension = raw.read_unaligned();
        ((*extension.playbackRendererInterface)
            .addPlaybackRegion
            .unwrap())(extension.playbackRendererRef, (&raw mut identity).cast());
        ((*extension.playbackRendererInterface)
            .removePlaybackRegion
            .unwrap())(extension.playbackRendererRef, (&raw mut identity).cast());
    }
    drop(model);
    // After the model terminates all owners are released; raw must not be accessed afterwards.
}

/// Mode verdict: it cannot settle before activation, and settles to Capture only after the grace
/// period following it. The verdict is evaluated on demand (`resolve_binding_mode`), so both
/// boundaries are pinned: not too early (the binding window is still open) and not never.
#[test]
fn the_binding_mode_resolves_only_after_the_grace_period() {
    let owner = Arc::new(ExtensionOwner::default());
    // The host has not activated: the binding window is open and any verdict is early.
    owner.resolve_binding_mode();
    assert_eq!(owner.mode(), InstanceMode::Undetermined);

    // Activated but still in the grace period: not settled either.
    owner.note_component_activated();
    owner.resolve_binding_mode();
    assert_eq!(owner.mode(), InstanceMode::Undetermined);

    // Grace period over and still unbound means Capture.
    *owner.set_active_at.lock_or_recover() = std::time::Instant::now()
        .checked_sub(ARA_BINDING_GRACE + std::time::Duration::from_secs(1));
    owner.resolve_binding_mode();
    assert_eq!(owner.mode(), InstanceMode::Capture);
    assert_eq!(
        owner.host_backend().kind(),
        hifishifter_kernel::editor::host::HostKind::Capture,
        "形态落定之后后端选择必须跟着翻"
    );
}
/// An instance that was bound and then closed must not silently become Capture: that is a truly
/// ended session. The criterion is `bound_once` (monotonic history), not "has a document now",
/// paired with "never bound gets a Capture session".
#[test]
fn an_instance_whose_ara_session_ended_does_not_fall_back_to_capture() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let session = owner.editor_session().unwrap();
    document.close();
    let error = match owner.editor_session() {
        Ok(_) => panic!("绑定过又关闭必须如实报错，而不是换成 Capture 会话"),
        Err(error) => error,
    };
    assert_eq!(
        crate::editor::errors::classify_error(&error),
        "terminal",
        "会话结束是终态：{error}"
    );
    assert!(
        owner.capture_session.get().is_none(),
        "不该顺手造一份 Capture 会话"
    );
    session.close();
}

/// After closing, the preparation queue must be replaced so a rebound instance can queue
/// snapshots. Problem 2b: `stop_editor()` closes the queue permanently and the old
/// `OnceLock::get_or_init` returned the same dead queue on rebind, so `request()` always failed.
#[test]
fn a_closed_preparation_queue_is_replaced_on_rebind() {
    let owner = ExtensionOwner::default();
    owner.ensure_preparation();
    let first = owner.preparation().expect("第一次 ensure 必须建出队列");
    first.close();
    assert!(first.is_closed(), "前提：队列已被关闭");
    owner.ensure_preparation();
    let second = owner.preparation().expect("关闭后必须换一条新队列");
    assert!(!second.is_closed(), "新队列必须是可用的");
    assert!(
        !Arc::ptr_eq(&first, &second),
        "必须真的换了对象，而不是复用已关闭的那条"
    );
}

/// Closing the document must not drop the native host adapter; only component destruction
/// releases it. Main regression of problems two/three: `stop_editor()` served both "document end"
/// and "component end", which dropped the REAPER adapter permanently and left the UI on "waiting
/// for host audio" after the host reused the processor.
#[test]
fn a_document_close_keeps_the_native_host_adapter() {
    let owner = ExtensionOwner::default();
    let host = crate::host::reaper::MockHost::new();
    // SAFETY: the context of MockHost stays alive during the test.
    unsafe { owner.bind_host_adapter(host.context()) };
    assert!(owner.native_host().is_some(), "前提：宿主适配器已绑定");

    owner.document_closed();
    assert!(
        owner.native_host().is_some(),
        "文档关闭不是组件结束：宿主适配器必须保留给下一份文档"
    );

    owner.stop_editor();
    assert!(owner.native_host().is_none(), "组件销毁必须释放宿主适配器");
}

/// While the old document is still alive, the instance must still be able to migrate to the new
/// one (the host may bind a new project before the old document closes; rejecting would leave
/// the new document without a renderer).
#[test]
fn a_live_document_does_not_block_rebinding_to_another_document() {
    use ara2_bridge::core::ApiGeneration;
    use ara2_bridge::plugin::ExtensionRoles;

    let owner = Arc::new(ExtensionOwner::default());
    let first = crate::render::document::DocumentSession::new(101);
    let first_raw = owner
        .bind_to_document(
            first.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::all(),
            None,
        )
        .expect("第一份文档必须能绑定");
    assert!(!first_raw.is_null());

    let second = crate::render::document::DocumentSession::new(102);
    let second_raw = owner
        .bind_to_document(
            second.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::all(),
            None,
        )
        .expect("旧文档仍活着时也必须能迁移到新文档");
    assert!(!second_raw.is_null());
    assert_eq!(owner.bound_document_id(), Some(102));
    assert!(
        first.renderer_owners().is_empty(),
        "旧文档不得继续持有本实例的租约"
    );
    assert_eq!(second.renderer_owners().len(), 1);
    first.close();
    second.close();
}

/// Invariant I1: one instance's assignment flutter must not revoke another instance's
/// authorization (the direct source of a crash: REAPER builds one instance per playback region
/// and the old document-level `scope_revision` criterion revoked the others' enumerations). Others
/// changing leaves my stamp valid; my own change invalidates it at once.
#[test]
fn one_instance_assignment_does_not_invalidate_another_prepared_version() {
    use ara2_bridge::core::ApiGeneration;
    use ara2_bridge::plugin::ExtensionRoles;

    let document = crate::render::document::DocumentSession::new(777);
    let first = Arc::new(ExtensionOwner::default());
    let second = Arc::new(ExtensionOwner::default());
    for owner in [&first, &second] {
        owner
            .bind_to_document(
                document.clone(),
                ApiGeneration::V2Final,
                ExtensionRoles::all(),
                ExtensionRoles::PLAYBACK_RENDERER,
                None,
            )
            .expect("两个 playback 实例必须能绑到同一份文档");
    }
    let stamp = second.host_query_stamp().expect("前提：票据可得");
    assert!(second.host_query_authorized(&stamp), "前提：票据有效");

    // The first instance's assignment changed: the step the host re-sends on every edit.
    first.assignment_revision.fetch_add(1, Ordering::AcqRel);
    assert!(
        second.host_query_authorized(&stamp),
        "另一个实例的 assignment 变化不得撤销本实例的枚举授权"
    );
    assert_eq!(
        second.assignment_revision(),
        0,
        "本实例的版本必须只由本实例的观察器推进"
    );

    // A change of its own must still invalidate its own stamp at once.
    second.assignment_revision.fetch_add(1, Ordering::AcqRel);
    assert!(
        !second.host_query_authorized(&stamp),
        "本实例自己的 assignment 变化必须让旧票据失效"
    );

    first.document_closed();
    second.document_closed();
    document.close();
}
/// First-snapshot gate: allow the first, refuse within the window, double the backoff on failure,
/// reset on success. It replaces the old "three boundaries of the wait budget": waiting is gone,
/// the config only decides the minimum interval between two grabs, and the gate also stops
/// re-grabbing on every tick after a failure.
#[test]
fn the_first_snapshot_gate_backs_off_and_resets_on_success() {
    let mut gate = super::FirstSnapshotGate::default();
    let start = std::time::Instant::now();
    assert!(gate.allow(start), "第一次必须放行");
    assert!(
        !gate.allow(start + std::time::Duration::from_millis(1)),
        "最短间隔之内不得重抢"
    );
    // After the first failure the backoff doubles: one pass in window 1, window 2 must be longer.
    let first_window = start + std::time::Duration::from_millis(300);
    assert!(gate.allow(first_window), "首个窗口到期必须重试");
    assert!(
        !gate.allow(first_window + std::time::Duration::from_millis(300)),
        "第二次失败之后退避必须翻倍"
    );
    // The backoff is capped: never beyond two seconds.
    let mut later = first_window;
    for _ in 0..8 {
        later += std::time::Duration::from_secs(2);
        assert!(gate.allow(later), "上限之内必须每两秒重试一次");
    }
    // A successful publish resets: the next one starts from the shortest interval.
    gate.satisfied();
    assert!(
        gate.allow(later + std::time::Duration::from_millis(300)),
        "成功之后闸门必须归零"
    );
}
/// Publish before the host asks for the first block: "when may we publish synchronously" must be
/// judged exactly, because source PCM is authorized asynchronously and a synchronous render
/// without material fails with `MissingSource`. Without PCM it must not say "can compute"; once
/// PCM arrives it must.
#[test]

fn the_inline_first_snapshot_sees_the_host_pcm_and_publishes() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    assert!(owner.is_bound(), "夹具的实例绑定在 ARA 文档上");
    // The fixture only fills `edit_sources` (the one the kernel render reads); the pass-through
    // path reads `sources`.
    document.sources.lock_or_recover().insert(
        "ara://source".into(),
        Arc::new(crate::render::source::SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
            version: 0,
            _reservation: None,
        }),
    );
    assert!(
        owner.has_pending_render_sources(),
        "PCM 到手之后必须认为可以渲染，否则第一份快照永远发不出去"
    );
    // And prove the premise leads to "can publish": with material present it can be computed.
    owner
        .prepare_job(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )))
        .expect("素材在手时第一份快照必须能算出并发布");
    assert!(
        owner.snapshots.iter().all(|snapshot| snapshot.is_ready()),
        "算完就必须有可播的快照"
    );
    document.close();
}
/// Late material is not "the same version rendered once more": source PCM is authorized
/// asynchronously, so rounds ending in `MissingSource` must not count in the repeat gate (I8),
/// since the source arriving changes no component of `PreparedVersion` and the gate would suppress
/// exactly the recovering round.
///
/// Criterion: after repeated failures with empty sources, the round where the material arrives
/// must publish as usual.
#[test]
fn a_late_source_still_gets_rendered_after_repeated_missing_source_rounds() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let cancel = || std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The fixture only fills `edit_sources`; `sources` read by the pass-through path is empty.
    for round in 0..=crate::render::extension::REPEAT_RENDER_LIMIT {
        let error = owner
            .prepare_job(cancel())
            .expect_err("缺源的轮次必须显式失败，而不是被当成发布成功");
        assert!(
            error.contains("MissingSource"),
            "第 {round} 轮的失败原因必须是缺源，实际是 {error}"
        );
    }
    assert!(
        !owner.snapshots.iter().all(|snapshot| snapshot.is_ready()),
        "缺源期间不可能有可播快照"
    );
    // The material arrives: none of the five version components changed, and this round must
    // publish as usual.
    document.sources.lock_or_recover().insert(
        "ara://source".into(),
        Arc::new(crate::render::source::SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
            version: 0,
            _reservation: None,
        }),
    );
    owner
        .prepare_job(cancel())
        .expect("素材到手的那一轮必须照常发布");
    assert!(
        owner.snapshots.iter().all(|snapshot| snapshot.is_ready()),
        "闸把恢复的那一次压掉时，这条时间线就永久停在尚未应用"
    );
    document.close();
}

/// The render facts of the ARA fallback must share identity and caliber with the native writer
/// (merge, never replace the whole table). Field shape (2026-11-22 02:06:22): two writers flipped
/// `loops=1` and `0` every round, so one cursor move caused four full mixdown rounds.
#[test]
fn the_ara_render_fact_fallback_merges_with_native_facts_instead_of_replacing_them() {
    use crate::host::geometry::{RenderFacts, RenderItemFacts};

    let owner = ExtensionOwner::default();
    let document = crate::render::document::DocumentSession::new(202);
    // Product of the native writer: item GUID keys + native truth (loop source on, channel mode 2).
    document.render_facts.lock_or_recover().items.insert(
        "item-A".to_string(),
        RenderItemFacts {
            reversed: false,
            loop_enabled: true,
            channel_mode: 2,
            timestretch: false,
            content_fade_head: false,
            content_fade_tail: false,
        },
    );
    // ARA side: region 1 is claimed by item-A, time stretch on.
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    document.regions.lock_or_recover().insert(
        key,
        hifishifter_ara::mapping::AraPlaybackRegion {
            audio_source_persistent_id: "source".into(),
            is_timestretch_enabled: true,
            ..Default::default()
        },
    );
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(key, "item-A".to_string());

    let stamp = super::binding::HostQueryStamp {
        document: document.clone(),
        model: document.revision.load(Ordering::Acquire),
        scope: document.scope_revision.load(Ordering::Acquire),
        assignment: owner.assignment_revision(),
        keys: Vec::new(),
    };
    owner.refresh_ara_render_facts(&stamp);

    let facts: &RenderFacts = &document.render_facts.lock_or_recover();
    assert_eq!(
        facts.items.len(),
        1,
        "不许出现 ara-region-* 的并行身份：键必须与原生写者一致"
    );
    let entry = facts
        .items
        .get("item-A")
        .expect("item-A 必须仍在（同一身份被更新，而不是被默认表覆盖）");
    assert!(
        entry.loop_enabled && entry.channel_mode == 2,
        "读不到的原生字段必须保留上一轮的真值，不许被安全默认覆盖"
    );
    assert!(entry.timestretch, "ARA 能给出的字段必须照实更新");
}

/// Invariant: `prepare()` never waits on any thread. The `AppHangB1` of REAPER 7.8.5 was exactly
/// this (a 2 s `wait_idle_until` in `endEditing`). The criterion reads `PreparationQueue::waits()`:
/// the wait count must be 0 regardless of host call, material or readiness.
#[test]
fn prepare_never_asks_the_worker_to_wait() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let baseline = owner.preparation().map_or(0, |queue| queue.waits());
    assert_eq!(
        baseline, 0,
        "夹具建立过程不得有等待（否则本用例对缺陷不敏感）"
    );
    owner.prepare();
    {
        let _call = crate::host::HostCallGuard::enter("test");
        owner.prepare();
    }
    owner.prepare();
    document.prepare_renderers();
    let waits = owner.preparation().map_or(0, |queue| queue.waits());
    assert_eq!(waits, 0, "准备入口不得在任何线程上等待 worker");
    document.close();
}
/// Invariant: `prepare_renderers` takes the queue-only path. Its main callers (ARA `end_editing`,
/// archive callbacks) are on the host thread, and host-triggered edits do not go through our
/// guard at all.
#[test]
fn the_document_prepare_never_waits_for_the_worker() {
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
    // Takes exactly the same entry as `end_editing`.
    document.prepare_renderers();
    let waits = owner.preparation().map_or(0, |queue| queue.waits());
    assert_eq!(waits, 0, "文档收口路径不得等准备 worker");
    document.close();
}

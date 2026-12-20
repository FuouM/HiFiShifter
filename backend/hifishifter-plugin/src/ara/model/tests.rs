/// A real model close must re-project edits; the math helper passing alone is not enough.
#[test]
fn source_parameters_move_and_stretch_in_real_document_transactions() {
    use ara2_bridge::plugin::ExtensionRoles;
    let mut model = ModelHandle::new();
    model.document = identity_document(&["A"]);
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    model.region_keys.push(key);
    region_owners()
        .lock_or_recover()
        .register(key, model.document_id, 0)
        .unwrap();
    model.remap_and_log();
    let document = model.session();
    let owner = Arc::new(crate::render::extension::ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            key as *mut _,
        );
    }
    let host = document.workspace_timeline().unwrap();
    let root = host.tracks[0].id.clone();
    document.publish_baseline(
        &root,
        hifishifter_kernel::editor::param_authority::RootBaseline {
            frame_period_ms: 100.,
            pitch_orig: vec![57.; 6],
            ready: true,
            ..Default::default()
        },
    );
    {
        let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits.authority.frame_period_ms = 100.;
        // The clip is [0, 0.5): 5 cells; the 6th frame belongs to the next material.
        edits
            .authority
            .write_range(
                &root,
                "pitch",
                0,
                &[60., 61., 62., 63., 64.],
                &[true; 5],
                0.0,
            )
            .unwrap();
        edits.revision = edits.revision.saturating_add(1);
    }
    assert!(!document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .is_pristine());
    // The fixture writes the authority directly: observe once so Move/Stretch have an old window.
    document.reconcile_parameter_geometry().unwrap();
    model.document.playback_regions[0].start_in_playback_time = 1.;
    model.document.playback_regions[0].duration_in_playback_time = 1.;
    model.document.playback_regions[0].is_timestretch_enabled = true;
    model.remap_and_log();
    let pitch = document.workspace_view().unwrap().params[&root]
        .pitch_edit
        .clone();
    document.close();
    assert!(pitch.len() >= 20, "authority仍停在旧项目数组: {pitch:?}");
    // 5 samples stretched to 200 ms cells interpolate to a 60-to-64 ramp, then hold 64.
    assert_eq!(
        &pitch[10..20],
        &[60., 60.5, 61., 61.5, 62., 62.5, 63., 63.5, 64., 64.]
    );
    // 0 is the "no user target" sentinel (see param_authority::RootBaseline::display).
    assert_eq!(pitch[0], 0., "旧位置不能继续遗留编辑");
    assert_eq!(pitch[5], 0., "窗口之外的第一格必须留在原位");
}
use super::*;
use ara2_bridge::core::{RegionSequenceKind, Registry};
use hifishifter_plugin_core::sync;

fn identity_document(order: &[&str]) -> AraDocument {
    let mut doc = hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap();
    doc.musical_contexts[0].region_sequences.clear();
    doc.playback_regions.clear();
    doc.audio_modifications.clear();
    for (index, name) in order.iter().enumerate() {
        doc.musical_contexts[0]
            .region_sequences
            .push(AraRegionSequence {
                name: Some(name.to_string()),
                order_index: index as i32,
                color: None,
                playback_region_count: 1,
            });
        let modification = format!("host-mod-{name}");
        let source = doc.audio_sources[0].persistent_id.clone();
        doc.audio_modifications.push(AraAudioModification {
            persistent_id: modification.clone(),
            audio_source_persistent_id: source.clone(),
        });
        doc.playback_regions.push(AraPlaybackRegion {
            audio_source_persistent_id: source,
            audio_modification_persistent_id: modification,
            region_sequence_index: Some(index),
            duration_in_modification_time: 0.5,
            duration_in_playback_time: 0.5,
            ..Default::default()
        });
    }
    doc
}

/// P0 regression: creating a region must advance the render version (see the design notes).
/// Asserts `revision` and `render_epoch`.
#[test]
fn creating_a_playback_region_advances_the_render_version() {
    let mut model = ModelHandle::new();
    model.document = identity_document(&["A"]);
    let before_revision = model.session.revision.load(Ordering::Acquire);
    let before_epoch = model.session.render_epoch.load(Ordering::Acquire);

    let mut sequence_identity = 0_u8;
    // SAFETY: only an opaque model-ref address; `create_playback_region` compares and registers
    // it as a key and never dereferences it. Valid for the call.
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();
    let properties =
        PlaybackRegionProperties::for_ara2(0, 0.0, 0.5, 0.0, 0.5, sequence_ref, None, None)
            .unwrap();
    let context = CreateContext::for_test(ApiGeneration::V2Final, 0xABCD);
    let modification = 0_usize;
    let sequence = 0_usize;
    PlaybackRegions::create_playback_region(
        &mut model,
        &context,
        &modification,
        &sequence,
        properties,
    )
    .expect("合法属性必须建出 region");

    // Callbacks only register; the close invalidates once.
    assert_eq!(
        model.session.revision.load(Ordering::Acquire),
        before_revision,
        "创建回调不得当场推进代次"
    );
    assert!(
        model.session.flush_content_invalidation(),
        "收口点必须真的失效一次（否则宿主几何清单不会刷新、新 region 拿不到 item GUID）"
    );
    assert!(
        model.session.revision.load(Ordering::Acquire) > before_revision,
        "新建 region 必须推进模型代次"
    );
    assert!(
        model.session.render_epoch.load(Ordering::Acquire) > before_epoch,
        "新建 region 必须推进快照代次，否则 prepare_job 早退、声音停在旧版本"
    );
}

/// The single-slot sync must equal the full rebuild item for item.
#[test]
fn a_slot_sync_matches_a_full_rebuild() {
    /// Canonical `(key, Debug reading)` form, sorted by key.
    fn canonical(model: &ModelHandle) -> (Vec<(u64, String)>, Vec<(u64, String)>) {
        let mut regions: Vec<(u64, String)> = model
            .session
            .regions
            .lock_or_recover()
            .iter()
            .map(|(key, region)| (*key, format!("{region:?}")))
            .collect();
        regions.sort();
        let mut clip_ids: Vec<(u64, String)> = model
            .session
            .clip_ids
            .lock_or_recover()
            .iter()
            .map(|(key, id)| (*key, id.clone()))
            .collect();
        clip_ids.sort();
        (regions, clip_ids)
    }
    type Tables = (
        HashMap<u64, hifishifter_ara::mapping::AraPlaybackRegion>,
        HashMap<u64, String>,
    );
    fn tables(model: &ModelHandle) -> Tables {
        (
            model.session.regions.lock_or_recover().clone(),
            model.session.clip_ids.lock_or_recover().clone(),
        )
    }
    fn restore(model: &ModelHandle, saved: &Tables) {
        *model.session.regions.lock_or_recover() = saved.0.clone();
        *model.session.clip_ids.lock_or_recover() = saved.1.clone();
    }

    let mut model = ModelHandle::new();
    model.document = identity_document(&["A", "B", "C", "D"]);
    model.region_keys.extend([11, 22, 33, 44]);
    model.destroyed_regions.insert(1);
    model
        .session
        .clip_ids
        .lock_or_recover()
        .insert(11, "ara-item-{11}".to_string());

    model.sync_session_derived_tables();
    let published = canonical(&model);
    assert!(
        published
            .1
            .iter()
            .any(|(key, id)| *key == 11 && id == "ara-item-{11}"),
        "夹具前提：已发布的 id 形态必须留在表里",
    );
    assert!(
        !published.0.iter().any(|(key, _)| *key == 22),
        "夹具前提：已销毁槽位的 key 不该在派生表里",
    );
    let before = tables(&model);

    model.document.playback_regions[2].start_in_playback_time = 4.25;
    model.sync_session_derived_tables();
    let expected_move = canonical(&model);
    assert_ne!(
        expected_move.0, published.0,
        "夹具前提：几何变化必须真的改变派生表",
    );
    restore(&model, &before);
    model.sync_session_derived_slot(2);
    assert_eq!(
        canonical(&model),
        expected_move,
        "存活槽位的增量同步必须与全量重建得到同一张表"
    );
    let after_move = tables(&model);

    model.destroyed_regions.insert(3);
    model.sync_session_derived_tables();
    let expected_destroy = canonical(&model);
    assert!(
        !expected_destroy.0.iter().any(|(key, _)| *key == 44),
        "夹具前提：销毁必须从 `regions` 里移除该槽位",
    );
    restore(&model, &after_move);
    model.sync_session_derived_slot(3);
    assert_eq!(
        canonical(&model),
        expected_destroy,
        "销毁槽位的增量同步必须与全量重建得到同一张表"
    );

    assert_eq!(
        model
            .session
            .clip_ids
            .lock_or_recover()
            .get(&11)
            .map(String::as_str),
        Some("ara-item-{11}"),
        "增量同步只补缺席的 key，绝不覆盖已发布的 id 形态"
    );
}

/// Builds a one-region model through the real create callback.
fn model_with_one_region() -> (ModelHandle, u64) {
    let mut model = ModelHandle::new();
    model.document = identity_document(&["A"]);
    model.document.playback_regions.clear();
    let mut sequence_identity = 0_u8;
    // SAFETY: only an opaque model-ref address, never dereferenced; valid for the call.
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();
    let properties =
        PlaybackRegionProperties::for_ara2(0, 0.0, 0.5, 0.0, 0.5, sequence_ref, None, None)
            .unwrap();
    let context = CreateContext::for_test(ApiGeneration::V2Final, 0xA1B2C3D4);
    let modification = 0_usize;
    let sequence = 0_usize;
    let slot = PlaybackRegions::create_playback_region(
        &mut model,
        &context,
        &modification,
        &sequence,
        properties,
    )
    .expect("合法属性必须建出 region");
    let key = model.region_keys[slot];
    (model, key)
}

/// After a deferred edit close the timeline must still be published (issue 2c).
#[test]
fn a_deferred_edit_close_still_publishes_the_timeline() {
    let (mut model, _key) = model_with_one_region();
    model.editing = true;
    model.session.editing_session.store(true, Ordering::Release);
    assert!(
        model.timeline.is_none(),
        "收口前不得发布时间线（读者可能还在读旧图）"
    );

    // Close: `remap_and_log` plus the flag reset (`HostContentScope` is unbuildable in tests).
    model.editing = false;
    model
        .session
        .editing_session
        .store(false, Ordering::Release);
    model.remap_and_log();
    assert!(
        model.timeline.is_some(),
        "收口必须发布时间线，否则界面永远停在等待宿主音频"
    );
    assert!(
        !model.session.editing_session.load(Ordering::Acquire),
        "收口必须解除编辑会话，否则后续通知会被 is_editing 拒绝"
    );
}

/// The same model delivered again is not remapped (see `remap_stamp` in the design notes).
#[test]
fn end_editing_skips_the_remap_when_the_model_did_not_change() {
    let (mut model, _key) = model_with_one_region();
    assert!(!model.remap_is_redundant());

    model.remap_and_log();
    assert!(model.timeline.is_some(), "首次重算必须发布时间线");
    assert!(
        model.remap_is_redundant(),
        "同一份模型再交付一次时，这次重算必须是冗余的"
    );

    // A real edit (geometry changed): must recompute.
    let mut state = 0_usize;
    let mut sequence_identity = 0_u8;
    // SAFETY: as above, an opaque model-ref address.
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();
    let moved =
        PlaybackRegionProperties::for_ara2(0, 0.0, 0.5, 0.25, 0.5, sequence_ref, None, None)
            .unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut state, moved)
        .expect("移动一条已知 region 必须成功");
    assert!(
        !model.remap_is_redundant(),
        "几何真的变了就必须重算，去重不得吞掉真实变化"
    );

    model.remap_and_log();
    assert!(model.remap_is_redundant());
}

/// A stuck rebind request skips the projection; geometry and PCM still publish.
#[test]
fn a_stuck_rebind_request_skips_projection_and_says_so() {
    let (mut model, _key) = model_with_one_region();
    model.remap_and_log();
    assert!(model.timeline.is_some(), "夹具必须先能正常收口");
    model
        .session
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .write_range(
            "ara-track-0",
            "pitch",
            0,
            &[60., 62., 64., 66.],
            &[true; 4],
            0.0,
        )
        .expect("seed the authority");
    model
        .session
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .needs_rebind = true;

    let mut state = 0_usize;
    let mut sequence_identity = 0_u8;
    // SAFETY: opaque model-ref address only (as in `model_with_one_region`).
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();
    let moved = PlaybackRegionProperties::for_ara2(0, 0.0, 0.5, 0.1, 0.5, sequence_ref, None, None)
        .unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut state, moved).expect("移动 region");
    model.remap_and_log();

    assert!(
        model.timeline.is_some(),
        "卡住时也必须继续发布时间线，否则用户连几何都看不到"
    );
    let start = model
        .session
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .as_ref()
        .and_then(|timeline| timeline.clips.first().map(|clip| clip.start_sec))
        .expect("发布时间线必须带 clip");
    assert!(
        (start - 0.1).abs() < 1e-6,
        "宿主的新几何必须已经发布（否则本用例测的就不是\"投影被跳过\"）：{start}"
    );
    let edits = model
        .session
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits);
    assert!(
        !edits.authority.is_pristine(),
        "权威本身必须保留（跳过投影不等于丢掉曲线）"
    );
    assert!(
        edits.params.is_empty(),
        "投影被跳过 ⇒ params 不得被写入：这正是用户看到的\"参数线不动\""
    );
}

/// A batch close publishes twice, not N times (WP-35).
#[test]
fn a_burst_of_end_editing_collapses_into_one_trailing_publish() {
    let mut model = ModelHandle::new();
    let t0 = std::time::Instant::now();
    assert!(
        !model.defer_remap_if_recent(t0),
        "第一笔必须立即发布：ready 要靠它置真"
    );
    model.last_remap_at = Some(t0);
    // The 52 rounds right after all merge.
    for step in 1..=52u32 {
        assert!(
            model.defer_remap_if_recent(t0 + std::time::Duration::from_micros(u64::from(step))),
            "同一窗口内的第 {step} 笔必须被合并"
        );
    }
    assert!(model.deferred_remap, "合并之后必须留下尾随待办");
    assert!(
        model.remap_deadline.is_some(),
        "尾随必须有明确的截止时刻，否则永远不会补发"
    );
    assert!(
        !model.defer_remap_if_recent(
            t0 + MODEL_REMAP_MAX_DEFER + std::time::Duration::from_millis(1)
        ),
        "合并必须有上限"
    );
}

/// The idempotence gate skips the remap, not the prepare (A5). Runs without the transaction
/// because `prepare_renderers` takes it itself (`render/document.rs:1283`).
#[test]
fn the_idempotence_gate_skips_the_remap_but_still_prepares_renderers() {
    let (mut model, _key) = model_with_one_region();
    let owner = Arc::new(crate::render::extension::ExtensionOwner::default());
    let _bound = owner
        .bind_to_document(
            model.session.clone(),
            ApiGeneration::V2Final,
            ara2_bridge::plugin::ExtensionRoles::all(),
            ara2_bridge::plugin::ExtensionRoles::all(),
            None,
        )
        .expect("夹具实例必须能绑定文档");

    model.remap_and_log();
    assert!(model.timeline.is_some());
    let published = model.session.revision.load(Ordering::Acquire);
    let prepares = owner.prepare_request_count();
    assert!(
        model.session.model_settled.load(Ordering::Acquire),
        "收口必须把 ready 置真：它是 ensure_loaded 判断\"宿主是否交付了输入\"的依据"
    );

    for _ in 0..3 {
        assert!(model.remap_is_redundant(), "同一份模型必须判为冗余");
        model.remap_and_log();
    }

    assert_eq!(
        owner.prepare_request_count(),
        prepares + 3,
        "三次冗余收口也必须各自准备一次渲染输入（否则 ready 的置真路径被跳过）"
    );
    assert!(
        model.session.model_settled.load(Ordering::Acquire),
        "冗余收口之后 ready 必须仍为真"
    );
    assert_eq!(
        model.session.revision.load(Ordering::Acquire),
        published,
        "同一份模型不得反复推进 revision，否则每次都会触发一次全量重载"
    );
    owner.await_preparation_idle(std::time::Duration::from_secs(3));
}

/// The fingerprint must not degrade when regions have no allocated key.
#[test]
fn the_remap_fingerprint_covers_regions_without_an_allocated_key() {
    let mut model = ModelHandle::new();
    model.document = identity_document(&["A", "B"]);
    assert!(
        model.region_keys.is_empty(),
        "本夹具直接构造 document，不经过 allocate_region"
    );
    assert_eq!(
        model.remap_fingerprint().len(),
        2,
        "没有身份 key 的 region 也必须留下自己的一行"
    );
    model.remap_and_log();
    assert!(model.remap_is_redundant());
    model.destroyed_regions.insert(0);
    assert!(!model.remap_is_redundant(), "真实变化不得被去重吞掉");
}

/// End-to-end host split (`destroy(parent) + create(left) + create(right)`) through the real
/// callbacks.
#[test]
fn a_host_split_keeps_both_halves_and_remaps_once() {
    let (mut model, parent_key) = model_with_one_region();
    model.remap_and_log();
    assert!(model.timeline().is_some(), "首次重算必须发布时间线");
    assert!(
        model
            .session
            .regions
            .lock_or_recover()
            .contains_key(&parent_key),
        "父段此刻应当是活的"
    );
    let after_setup = model.session.revision.load(Ordering::Acquire);
    let epoch_after_setup = model.session.render_epoch.load(Ordering::Acquire);

    let mut sequence_identity = 0_u8;
    // SAFETY: opaque model-ref address only (as in `model_with_one_region`).
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();

    PlaybackRegions::destroy_playback_region(&mut model, 0_usize);
    let modification = 0_usize;
    let sequence = 0_usize;
    for (key, lo, hi) in [(0x1111_u64, 0.0_f64, 0.25_f64), (0x2222, 0.25, 0.5)] {
        let properties = PlaybackRegionProperties::for_ara2(
            0,
            lo,
            hi - lo,
            lo,
            hi - lo,
            sequence_ref,
            None,
            None,
        )
        .unwrap();
        let context = CreateContext::for_test(ApiGeneration::V2Final, key);
        PlaybackRegions::create_playback_region(
            &mut model,
            &context,
            &modification,
            &sequence,
            properties,
        )
        .expect("半段必须建得出来");
    }

    assert_eq!(
        model.session.revision.load(Ordering::Acquire),
        after_setup,
        "回调不得当场推进代次"
    );
    assert!(model.session.flush_content_invalidation());
    assert!(
        model.session.revision.load(Ordering::Acquire) > after_setup,
        "destroy + 两次 create 必须失效一次渲染版本（否则宿主几何清单与快照都不刷新）"
    );
    assert!(
        model.session.render_epoch.load(Ordering::Acquire) > epoch_after_setup,
        "同一批 mutation 也必须推进快照代次"
    );
    assert!(
        !model.session.flush_content_invalidation(),
        "同一批 mutation 只该失效一次"
    );

    assert!(!model.remap_is_redundant());
    model.remap_and_log();
    assert!(model.remap_is_redundant());

    let workspace_keys = model.session.regions.lock_or_recover().clone();
    assert!(
        !workspace_keys.contains_key(&parent_key),
        "父段销毁后不应还留在派生表里"
    );
    let timeline = model.timeline().unwrap();
    assert_eq!(
        timeline.clips.len(),
        2,
        "两个半段都必须出现在时间线里（否则用户看到的是\"分割后片段消失\"）: {:?}",
        timeline
            .clips
            .iter()
            .map(|clip| clip.id.as_str())
            .collect::<Vec<_>>()
    );
}

/// Re-delivering the same geometry must not invalidate the render version.
#[test]
fn redelivering_the_same_geometry_does_not_invalidate_the_render_version() {
    let (mut model, _key) = model_with_one_region();
    let mut state = 0_usize;
    let mut sequence_identity = 0_u8;
    // SAFETY: opaque model-ref address only (as in `model_with_one_region`).
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();

    let before_revision = model.session.revision.load(Ordering::Acquire);
    let before_epoch = model.session.render_epoch.load(Ordering::Acquire);

    let same = PlaybackRegionProperties::for_ara2(0, 0.0, 0.5, 0.0, 0.5, sequence_ref, None, None)
        .unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut state, same).unwrap();
    assert_eq!(
        model.session.revision.load(Ordering::Acquire),
        before_revision,
        "重复交付同一份几何不得推进模型代次"
    );
    assert_eq!(
        model.session.render_epoch.load(Ordering::Acquire),
        before_epoch,
        "重复交付同一份几何不得推进快照代次"
    );

    let jittered = PlaybackRegionProperties::for_ara2(
        0,
        0.0,
        0.5 + 1e-12,
        0.0,
        0.5 + 1e-12,
        sequence_ref,
        None,
        None,
    )
    .unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut state, jittered).unwrap();
    assert_eq!(
        model.session.revision.load(Ordering::Acquire),
        before_revision,
        "容差内的抖动不得被当成一次真实编辑"
    );

    let moved =
        PlaybackRegionProperties::for_ara2(0, 0.0, 0.5, 0.25, 0.5, sequence_ref, None, None)
            .unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut state, moved).unwrap();
    assert!(model.session.flush_content_invalidation());
    assert!(
        model.session.revision.load(Ordering::Acquire) > before_revision,
        "真实编辑必须失效渲染版本，否则声音停在旧位置"
    );
}

/// After a save, a rebuilt graph's index must not decide old-edit ownership.
#[test]
fn persisted_b_edits_follow_host_identity_after_deleting_a_and_reordering_creation() {
    let mut model = ModelHandle::new();
    model.document = identity_document(&["A", "B"]);
    model.remap_and_log();
    let host = model.timeline().unwrap().clone();
    let mut client = host.clone();
    client.tracks[1].volume = 0.25;
    client.params_by_root_track.insert(
        "ara-track-1".into(),
        hifishifter_kernel::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_edit_user_modified: true,
            pitch_edit: vec![62.0, 64.0],
            ..Default::default()
        },
    );
    client.tracks.remove(0);
    let mut view = host.clone();
    view.tracks.remove(0);
    *model
        .session
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits) = crate::state_channel::EditState::default()
        .merge(&view, &client, 0)
        .unwrap();
    model.destroyed_regions.insert(0);
    model.remap_and_log();
    let bytes = model
        .session
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .encode()
        .unwrap();
    for order in [vec!["B"], vec!["B", "A"]] {
        let mut reopened = ModelHandle::new();
        reopened.document = identity_document(&order);
        reopened
            .session
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .restore(&bytes)
            .unwrap();
        reopened.remap_and_log();
        let mut timeline = reopened.timeline().unwrap().clone();
        reopened
            .session
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .apply(&mut timeline);
        assert_eq!(timeline.tracks[0].name, "B");
        assert_eq!(
            timeline.tracks[0].volume, 0.25,
            "B-first必须保留B音量而不依赖旧序号"
        );
        assert_eq!(
            timeline.params_by_root_track["ara-track-0"].pitch_edit,
            [62.0, 64.0]
        );
        if timeline.tracks.len() > 1 {
            assert_eq!(timeline.tracks[1].volume, 1.0, "不得串到A");
        }
        timeline.clips.retain(|clip| clip.track_id == "ara-track-0");
        let pcm = std::collections::HashMap::from([(
            reopened.document.audio_sources[0].persistent_id.clone(),
            hifishifter_kernel::mixdown::MixdownPcm::whole(
                44100,
                1,
                vec![0.2; 22050],
                hifishifter_kernel::mixdown::SourceIdentity {
                    version: 0,
                    stamp: 0,
                },
            ),
        )]);
        let options = hifishifter_kernel::mixdown::MixdownOptions {
            sample_rate: 44100,
            start_sec: 0.0,
            end_sec: Some(0.5),
            stretch: hifishifter_kernel::time_stretch::StretchAlgorithm::LinearResample,
            apply_pitch_edit: false,
            output: hifishifter_kernel::encode::OutputSpec::wav_32f(),
            quality_preset: hifishifter_kernel::mixdown::QualityPreset::Export,
            cancel_flag: None,
            progress: None,
            cache_stats: None,
            // This test exercises the mixer’s own volume semantics, not ARA ownership.
            gain_scope: hifishifter_kernel::gain::GainScope::AppOwned,
        };
        let (_, _, _, samples) =
            hifishifter_kernel::mixdown::render_mixdown_with_pcm(&timeline, options, &pcm).unwrap();
        assert!(
            samples.iter().all(|sample| (*sample - 0.05).abs() < 1e-6),
            "重建后B输出保留0.25音量"
        );
    }
}

/// Moving to another sequence migrates geometry and the member table together.
#[test]
fn region_sequence_update_moves_the_editor_membership() {
    let mut model = ModelHandle::new();
    model.document = hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap();
    let mut registry = Registry::<RegionSequenceKind, ()>::new(2);
    let old_handle = registry.insert(()).unwrap();
    let new_handle = registry.insert(()).unwrap();
    let old = registry.model_ref(old_handle).unwrap();
    let new = registry.model_ref(new_handle).unwrap();
    let old_key = old.as_raw() as usize as u64;
    let new_key = new.as_raw() as usize as u64;
    let region = Box::new(0_u8);
    let region_key = (&*region as *const u8) as u64;
    model.region_keys.push(region_key);
    model
        .sequence_index_by_model_ref
        .insert(old_key as usize, 0);
    model
        .sequence_index_by_model_ref
        .insert(new_key as usize, 1);
    model
        .session
        .sequence_regions
        .lock_or_recover()
        .insert(old_key, [region_key].into_iter().collect());
    model
        .session
        .sequence_regions
        .lock_or_recover()
        .insert(new_key, HashSet::new());
    let properties =
        PlaybackRegionProperties::for_ara2(1, 0.0, 1.0, 2.0, 1.0, new, None, None).unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut 0, properties).unwrap();
    assert_eq!(
        model.document.playback_regions[0].region_sequence_index,
        Some(1)
    );
    assert!(model.session.sequence_regions.lock_or_recover()[&old_key].is_empty());
    assert_eq!(
        model.session.sequence_regions.lock_or_recover()[&new_key],
        [region_key].into_iter().collect()
    );
}

/// Grant/revoke callbacks update the source table; no old PCM after a version refresh.
#[test]
fn source_grant_version_change_and_revocation_refresh_only_host_pcm() {
    use ara2_bridge::plugin::{HostAudioSourceRef, HostClients};
    let mut model = ModelHandle::new();
    model.document = hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap();
    model.document.audio_sources[0].sample_count = 4;
    let mut fixture = crate::test_host::HostFixture::new(vec![vec![0.1, 0.2, 0.3, 0.4]]);
    let host = fixture.instance();
    // SAFETY: the stable fixture lives until the clients and the model's grant scope are released.
    let clients = unsafe { HostClients::from_raw(&host, ApiGeneration::V2Final) }.unwrap();
    let mut identity = 0_u8;
    // SAFETY: only an opaque host source identity, alive until all callbacks end.
    let source = unsafe { HostAudioSourceRef::from_raw((&raw mut identity).cast()) }.unwrap();
    let mut slot = 0;
    let original_revision = model.session.revision.load(Ordering::Acquire);
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::enable_audio_source_samples_access(&mut model, &mut slot, true, &scope)
        })
        .unwrap();
    assert_eq!(
        model.session.revision.load(Ordering::Acquire),
        original_revision,
        "授权不改变宿主模型版本"
    );
    let id = model.document.audio_sources[0].persistent_id.clone();
    assert_eq!(
        model.session.sources.lock_or_recover()[&id].planes[0],
        [0.1, 0.2, 0.3, 0.4]
    );
    fixture.planes[0] = vec![0.5, 0.6, 0.7, 0.8];
    let before_content = model.session.revision.load(Ordering::Acquire);
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::update_audio_source_content(
                &mut model,
                &mut slot,
                None,
                ContentUpdateScopes::empty(),
                &scope,
            )
        })
        .unwrap();
    assert!(
        model.session.revision.load(Ordering::Acquire) > before_content,
        "真实内容通知推进模型版本"
    );
    assert_eq!(
        model.session.sources.lock_or_recover()[&id].planes[0],
        [0.5, 0.6, 0.7, 0.8]
    );
    assert_eq!(model.session.sources.lock_or_recover()[&id].version, 1);
    let before_revoke = model.session.revision.load(Ordering::Acquire);
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::enable_audio_source_samples_access(&mut model, &mut slot, false, &scope)
        })
        .unwrap();
    assert_eq!(
        model.session.revision.load(Ordering::Acquire),
        before_revoke,
        "撤权不使GUI快照冲突"
    );
    assert_eq!(
        fixture.created.load(Ordering::Acquire),
        fixture.destroyed.load(Ordering::Acquire),
        "reader同步释放"
    );
    assert!(model.session.sources.lock_or_recover().is_empty());
    assert_eq!(
        model.session.edit_sources.lock_or_recover()[&id].planes[0],
        [0.5, 0.6, 0.7, 0.8]
    );
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::deactivate_audio_source(&mut model, &mut slot, true, &scope)
        })
        .unwrap();
    assert!(model.session.edit_sources.lock_or_recover().is_empty());
    assert!(
        model.session.revision.load(Ordering::Acquire) > before_revoke,
        "停用确实改变模型"
    );
}

/// A source restored from undo history must re-read its PCM (issue 3).
#[test]
fn a_source_deactivated_for_undo_is_restored_on_reactivation() {
    use ara2_bridge::plugin::{HostAudioSourceRef, HostClients};
    let mut model = ModelHandle::new();
    model.document = identity_document(&["B"]);
    model.document.audio_sources[0].sample_count = 4;
    let mut fixture = crate::test_host::HostFixture::new(vec![vec![0.1, 0.2, 0.3, 0.4]]);
    let host = fixture.instance();
    // SAFETY: the fixture and opaque source identity live until all scopes are released.
    let clients = unsafe { HostClients::from_raw(&host, ApiGeneration::V2Final) }.unwrap();
    let mut identity = 0_u8;
    let source = unsafe { HostAudioSourceRef::from_raw((&raw mut identity).cast()) }.unwrap();
    let mut slot = 0;
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::enable_audio_source_samples_access(&mut model, &mut slot, true, &scope)
        })
        .unwrap();
    let id = model.document.audio_sources[0].persistent_id.clone();
    assert!(
        model
            .session
            .edit_sources
            .lock_or_recover()
            .contains_key(&id),
        "前提：授权后必须已有 PCM"
    );
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::deactivate_audio_source(&mut model, &mut slot, true, &scope)
        })
        .unwrap();
    assert!(
        !model
            .session
            .edit_sources
            .lock_or_recover()
            .contains_key(&id),
        "停用后必须撤销 PCM"
    );
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::deactivate_audio_source(&mut model, &mut slot, false, &scope)
        })
        .unwrap();
    assert!(
        model
            .session
            .edit_sources
            .lock_or_recover()
            .contains_key(&id),
        "重新激活必须重读 PCM，而不是停在无源状态"
    );
}

/// Re-granting access re-admits the cached PCM without a re-read (WP-6).
#[test]
fn a_re_access_re_admits_the_cached_pcm_without_reading_again() {
    use crate::render::document::SourceState;
    use ara2_bridge::plugin::{HostAudioSourceRef, HostClients};
    let mut model = ModelHandle::new();
    model.document = identity_document(&["B"]);
    model.document.audio_sources[0].sample_count = 4;
    let mut fixture = crate::test_host::HostFixture::new(vec![vec![0.1, 0.2, 0.3, 0.4]]);
    let host = fixture.instance();
    // SAFETY: the fixture and opaque source identity live until all scopes are released.
    let clients = unsafe { HostClients::from_raw(&host, ApiGeneration::V2Final) }.unwrap();
    let mut identity = 0_u8;
    let source = unsafe { HostAudioSourceRef::from_raw((&raw mut identity).cast()) }.unwrap();
    let mut slot = 0;
    let id = model.document.audio_sources[0].persistent_id.clone();
    clients
        .with_audio_source_management(source, |scope| {
            AudioSources::enable_audio_source_samples_access(&mut model, &mut slot, true, &scope)
        })
        .unwrap();
    let readers_after_first = fixture.created.load(Ordering::Acquire);
    let cached = model.session.edit_sources.lock_or_recover()[&id].clone();
    for cycle in 0..5 {
        clients
            .with_audio_source_management(source, |scope| {
                AudioSources::enable_audio_source_samples_access(
                    &mut model, &mut slot, false, &scope,
                )
            })
            .unwrap();
        assert!(model.session.sources.lock_or_recover().is_empty());
        assert_eq!(
            model.session.source_states.lock_or_recover().get(&id),
            Some(&SourceState::Revoked),
            "cycle {cycle}: disable revokes the render authority"
        );
        clients
            .with_audio_source_management(source, |scope| {
                AudioSources::enable_audio_source_samples_access(
                    &mut model, &mut slot, true, &scope,
                )
            })
            .unwrap();
        assert_eq!(
            fixture.created.load(Ordering::Acquire),
            readers_after_first,
            "cycle {cycle}: re-access must not create another reader"
        );
        let readmitted = model.session.sources.lock_or_recover()[&id].clone();
        assert!(
            Arc::ptr_eq(&cached, &readmitted),
            "cycle {cycle}: must re-admit the cached PCM Arc"
        );
        assert_eq!(
            model.session.source_states.lock_or_recover().get(&id),
            Some(&SourceState::Published),
            "cycle {cycle}: re-admitted PCM is Published again"
        );
    }
}

/// The head/tail snapshot is installed once at the close (WP-6).
#[test]
fn head_tail_snapshot_is_installed_once_at_the_settle_point() {
    let mut model = ModelHandle::new();
    let key = 0x51_u64;
    model.region_keys.push(key);
    let adapter = model.head_tail.clone().unwrap();
    assert_eq!(adapter.retained_snapshot_count(), 1);
    PlaybackRegions::destroy_playback_region(&mut model, 0);
    assert!(
        model.pending_head_tail,
        "destroy must only mark the snapshot dirty"
    );
    assert_eq!(
        adapter.retained_snapshot_count(),
        1,
        "the region callback must not rebuild the snapshot"
    );
    assert!(model.flush_pending_head_tail());
    assert!(!model.pending_head_tail);
    assert_eq!(
        adapter.query(key),
        None,
        "the destroyed region is removed from the snapshot"
    );
    assert_eq!(
        adapter.retained_snapshot_count(),
        1,
        "the settle point installs exactly one snapshot"
    );
}

/// Without a leaf-first destroy, the whole document's identities must still be revoked.
#[test]
fn dropping_a_model_with_live_regions_revokes_its_identities() {
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    let document_id;
    {
        let model = ModelHandle::new();
        document_id = model.document_id;
        region_owners()
            .lock_or_recover()
            .register(key, model.document_id, 0)
            .unwrap();
    }
    assert!(
        region_owners().lock_or_recover().owner_of(key).is_none(),
        "模型释放必须撤销文档身份，否则下一次文档会被遗留 key 卡住"
    );
    assert_ne!(document_id, 0, "文档身份必须非零（0 是无效身份）");
    let replacement = ModelHandle::new();
    assert_eq!(
        region_owners()
            .lock_or_recover()
            .register(key, replacement.document_id, 0),
        Ok(())
    );
}

/// The real destroy callback must revoke the index.
#[test]
fn destroying_a_model_region_revokes_its_global_identity() {
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    let mut model = ModelHandle::new();
    model.region_keys.push(key);
    region_owners()
        .lock_or_recover()
        .register(key, model.document_id, 0)
        .unwrap();
    PlaybackRegions::destroy_playback_region(&mut model, 0);
    assert!(region_owners().lock_or_recover().resolve(&[key]).is_err());
}

/// An old document's Drop must not revoke an identity a new document reused.
#[test]
fn document_teardown_and_fallback_drop_do_not_revoke_another_document() {
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    let mut old = ModelHandle::new();
    region_owners()
        .lock_or_recover()
        .register(key, old.document_id, 0)
        .unwrap();
    DocumentLifecycle::destroy_document(&mut old, ());
    assert!(region_owners().lock_or_recover().resolve(&[key]).is_err());
    let replacement = ModelHandle::new();
    region_owners()
        .lock_or_recover()
        .register(key, replacement.document_id, 0)
        .unwrap();
    drop(old);
    assert_eq!(
        region_owners().lock_or_recover().resolve(&[key]).unwrap(),
        (replacement.document_id, vec![0])
    );
    drop(replacement);
    assert!(region_owners().lock_or_recover().resolve(&[key]).is_err());
}

/// A reopened document reclaims stale keys (no `DuplicateRegion`; see the design notes).
#[test]
fn a_reopened_document_reclaims_the_previous_documents_region_key() {
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    let old = ModelHandle::new();
    region_owners()
        .lock_or_recover()
        .register(key, old.document_id, 7)
        .unwrap();
    // `old` must stay alive, or its Drop would revoke the key.
    let old_document = old.document_id;
    let reopened = ModelHandle::new();
    assert_ne!(old_document, reopened.document_id);
    assert_eq!(
        region_owners()
            .lock_or_recover()
            .register(key, reopened.document_id, 0),
        Ok(())
    );
    assert_eq!(
        region_owners().lock_or_recover().resolve(&[key]).unwrap(),
        (reopened.document_id, vec![0])
    );
    assert_eq!(
        region_owners()
            .lock_or_recover()
            .register(key, reopened.document_id, 1),
        Err(crate::render::ownership::OwnershipError::DuplicateRegion)
    );
}

/// Host move and stretch updates replace the existing region.
#[test]
fn host_region_update_changes_the_mapped_clip() {
    let mut model = ModelHandle::new();
    model.document = hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap();
    let mut index = 0;
    let mut sequences = Registry::<RegionSequenceKind, ()>::new(1);
    let handle = sequences.insert(()).unwrap();
    let sequence = sequences.model_ref(handle).unwrap();
    let properties =
        PlaybackRegionProperties::for_ara2(1, 0.25, 1.5, 5.0, 3.0, sequence, Some("moved"), None)
            .unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut index, properties).unwrap();
    model.remap_and_log();
    let timeline = model.timeline().unwrap();
    assert_eq!(timeline.clips.len(), 1);
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 5.0);
    assert_eq!(clip.length_sec, 3.0);
    assert_eq!(clip.source_start_sec, 0.25);
    assert_eq!(clip.playback_rate, 0.5);
    assert_eq!(clip.name, "moved");
    assert!(
        timeline.tracks.iter().all(|track| track.pitch_analysis_algo
            == hifishifter_kernel::state::PitchAnalysisAlgo::NsfHifiganOnnx),
        "插件新宿主轨道默认HiFiGAN"
    );
}

/// After a region delete only live regions remain.
#[test]
fn destroying_a_region_removes_it_from_the_timeline() {
    let mut model = ModelHandle::new();
    model.document = hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap();
    PlaybackRegions::destroy_playback_region(&mut model, 0);
    model.remap_and_log();
    assert!(model.timeline().unwrap().clips.is_empty());
}

/// Tempo-map position queries and quarter-to-second conversion.
#[test]
fn host_tempo_and_bar_signatures_resolve_by_position() {
    let raw = vec![(0.0, 0.0, 120.0), (2.0, 4.0, 120.0)];
    assert_eq!(quarters_to_seconds(&raw, 0.0), Some(0.0));
    assert_eq!(quarters_to_seconds(&raw, 2.0), Some(1.0));
    assert_eq!(quarters_to_seconds(&raw, 4.0), Some(2.0));
    assert_eq!(quarters_to_seconds(&raw, 6.0), Some(3.0));
    assert_eq!(quarters_to_seconds(&raw, -1.0), Some(0.0));
    assert_eq!(quarters_to_seconds(&[], 1.0), None);

    let map = HostTempoMap {
        tempo: vec![(0.0, 120.0), (2.0, 60.0)],
        meter: vec![(0.0, 4, 4), (2.0, 3, 4)],
    };
    assert_eq!(map.bpm_at(-1.0), Some(120.0));
    assert_eq!(map.bpm_at(1.0), Some(120.0));
    assert_eq!(map.bpm_at(2.0), Some(60.0));
    assert_eq!(map.bpm_at(99.0), Some(60.0));
    assert_eq!(map.meter_at(0.5), Some((4, 4)));
    assert_eq!(map.meter_at(2.5), Some((3, 4)));
    assert!(!map.is_empty());
    assert!(HostTempoMap::default().is_empty());
    assert_eq!(HostTempoMap::default().bpm_at(0.0), None);
}

/// Mutation callbacks update the derived tables at once, without waiting for `endEditing`.
#[test]
fn a_destroyed_region_leaves_the_session_tables_before_end_editing() {
    let mut model = ModelHandle::new();
    model.document = hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap();
    model.region_keys.push(4242);
    region_owners()
        .lock_or_recover()
        .register(4242, model.document_id, 0)
        .unwrap();
    model.remap_and_log();
    let session = model.session();
    assert!(
        session.clip_ids.lock_or_recover().contains_key(&4242),
        "映射之后 clip_ids 必须带上这个 region"
    );
    assert!(session.regions.lock_or_recover().contains_key(&4242));

    PlaybackRegions::destroy_playback_region(&mut model, 0);
    assert!(
        !session.regions.lock_or_recover().contains_key(&4242),
        "派生表必须在销毁那一刻就反映新图，不能等 endEditing"
    );
    assert!(
        !session.clip_ids.lock_or_recover().contains_key(&4242),
        "clip_ids 同理：它已按 key 逐条清理，派生表不能把它加回来"
    );

    // Identity still derives from the key (B1 degraded path).
    assert_eq!(
        session.clip_id_for(4242).as_deref(),
        Some("ara-region-4242")
    );
}

/// A destroyed region sequence must vanish from the derived tables (the post-create state is set
/// up directly: `CreateContext` cannot be built in tests).
#[test]
fn a_destroyed_region_sequence_leaves_the_session_tables() {
    let mut model = ModelHandle::new();
    let session = model.session();
    session
        .sequence_track_index
        .lock_or_recover()
        .insert(0xAAAA, 0);
    session
        .sequence_track_index
        .lock_or_recover()
        .insert(0xBBBB, 1);
    model.sequence_persistent_ids = vec![(0xAAAA).to_string(), (0xBBBB).to_string()];
    // T7: destroy must erase the ref tables too (`region_sequence_of` resolves by ref first).
    model.document.sequence_refs = vec![0xAAAA, 0xBBBB];
    model.sequence_index_by_model_ref.insert(0xAAAA, 0);
    model.sequence_index_by_model_ref.insert(0xBBBB, 1);

    RegionSequences::destroy_region_sequence(&mut model, 0);

    assert_eq!(
        model.document.sequence_refs,
        vec![0, 0xBBBB],
        "已销毁槽位的 ref 必须清零（下标保持对齐），否则旧 ref 仍可被解析"
    );
    assert!(
        !model.sequence_index_by_model_ref.contains_key(&0xAAAA),
        "反向表必须同时清理旧 key"
    );
    assert_eq!(
        model.sequence_index_by_model_ref.get(&0xBBBB),
        Some(&1),
        "另一条序列的映射不能受影响"
    );

    let index = session.sequence_track_index.lock_or_recover();
    assert!(
        !index.contains_key(&0xAAAA),
        "销毁序列必须同时清掉参数根边，否则已删除的轨仍会被认成参数根"
    );
    assert!(
        !index.values().any(|value| *value == 0),
        "指向该下标的边也要清掉"
    );
    assert!(
        index.contains_key(&0xBBBB) && index.values().any(|value| *value == 1),
        "另一条序列不能受影响"
    );
    assert_eq!(
        model.sequence_persistent_ids[0], "",
        "该槽的宿主身份必须抹掉，映射层随即退回位置身份"
    );
}

/// Missing sequence attribution maps successfully (see `region_sequence_of`): the instance is not
/// bricked and `ready` is true.
#[test]
fn missing_sequence_attribution_publishes_clips_without_bricking_the_instance() {
    use std::sync::atomic::Ordering;

    let mut model = ModelHandle::new();
    // One region declared, two listed, neither with `regionSequenceIndex`: the extra joins the
    // first sequence.
    model.document = hifishifter_ara::mapping::ara_document_from_json(
        r#"{
                "audioSources": [ { "persistentID": "s", "sampleRate": 44100.0 } ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [ { "regionSequences": [ { "playbackRegionCount": 1 } ] } ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .unwrap();

    model.remap_and_log();
    let timeline = model.timeline().expect("归属缺失不得整份失败");
    assert_eq!(timeline.clips.len(), 2);
    assert!(
        model.session.model_settled.load(Ordering::Acquire),
        "成功映射必须经 `prepare_renderers` 把 `ready` 置真"
    );
}

/// Destroyed slots are reused; the structures do not grow with the edit count.
#[test]
fn destroyed_region_slots_are_reused_instead_of_growing_the_vectors() {
    // A live heap address as key avoids colliding in `region_owners` with parallel tests.
    let owners = [
        Box::new(0_u8),
        Box::new(0_u8),
        Box::new(0_u8),
        Box::new(0_u8),
    ];
    let key = |index: usize| (&*owners[index] as *const u8) as u64;

    let mut model = ModelHandle::new();
    for slot in 0..3 {
        model
            .allocate_region(key(slot), AraPlaybackRegion::default())
            .unwrap();
    }
    assert_eq!(model.region_keys.len(), 3);
    assert_eq!(model.document.playback_regions.len(), 3);

    PlaybackRegions::destroy_playback_region(&mut model, 1);
    assert_eq!(model.destroyed_regions, HashSet::from([1_usize]));
    assert_eq!(model.region_keys.len(), 3, "销毁不得压缩下标");

    let index = model
        .allocate_region(key(3), AraPlaybackRegion::default())
        .unwrap();
    assert_eq!(index, 1);
    assert_eq!(model.region_keys.len(), 3, "槽位复用不得增长向量");
    assert_eq!(model.document.playback_regions.len(), 3);
    assert!(model.destroyed_regions.is_empty());
    assert_eq!(model.region_keys[0], key(0));
    assert_eq!(model.region_keys[1], key(3));
    assert_eq!(model.region_keys[2], key(2));
}

/// Without `endEditing`, `notifyModelUpdates` must also publish the model.
#[test]
fn a_model_update_without_end_editing_still_publishes_the_timeline() {
    let mut model = ModelHandle::new();
    model.document = identity_document(&["B"]);
    let key = 5150_u64;
    model.region_keys.push(key);
    region_owners()
        .lock_or_recover()
        .register(key, model.document_id, 0)
        .unwrap();
    assert!(model.timeline.is_none(), "前提：还没有发布过时间线");
    model.mark_model_dirty();
    assert!(
        DocumentLifecycle::flush_pending_model_updates(&mut model),
        "dirty 模型必须被收口"
    );
    assert!(model.timeline.is_some(), "没有 endEditing 也必须发布时间线");
    assert!(
        !DocumentLifecycle::flush_pending_model_updates(&mut model),
        "没有新变化时不得重复重算"
    );
}

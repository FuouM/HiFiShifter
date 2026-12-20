/// 真实模型稳定收口必须重新投影编辑，不能只有数学helper通过而GUI/authority仍在旧位置。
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
        let mut edits = document
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits);
        edits.authority.frame_period_ms = 100.;
        // clip 是 [0, 0.5)，也就是 5 格 × 100 ms。这里**只能画 5 帧**：
        // 第 6 帧（0.5 s）是窗口终点那一格，属于下一段素材。写进去会让它跟着
        // 这条 clip 一起被搬走 —— 用户看到"移动之后，后面那条线的第一帧没了"。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .authority
        .is_pristine());
    // 生产路径在绑定/收口时已经用初始几何建立日志；这里是直接写权威的测试夹具，
    // 必须先完成一次 observe，后面的 Move/Stretch 才有“旧窗口”可比较。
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
    // [1.0, 2.0) 十帧：5 个样本被拉成 200 ms 一格，逐帧插值后是一条 60→64 的
    // 斜坡；最后一格外保持末值 64 —— 这一格正是"边缘帧"曾经丢失的地方。
    assert_eq!(
        &pitch[10..20],
        &[60., 60.5, 61., 61.5, 62., 62.5, 63., 63.5, 64., 64.]
    );
    // 0 是"这一帧没有用户目标"的唯一哨兵（见 param_authority::RootBaseline::display）：
    // 原始曲线留在 pitch_orig，显示层不再复制基线进 pitch_edit。旧位置既没有编辑
    // run，就必须是 0；用户画的那条（60）已经跟着 clip 搬到 [10..20]。
    assert_eq!(pitch[0], 0., "旧位置不能继续遗留编辑");
    // 窗口终点那一格（0.5 s）不属于这条 clip：既不能被搬走，也不能凭空生成编辑。
    assert_eq!(pitch[5], 0., "窗口之外的第一格必须留在原位");
}
use super::*;
use ara2_bridge::core::{RegionSequenceKind, Registry};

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

/// **新建 region 必须推进渲染版本。**
///
/// 【为什么这条是 P0 回归】分割在 ARA 侧是 `destroy(父) + create(左) + create(右)`。
/// `destroy_playback_region` 会失效，但那次失效发生在**两条新 region 还不存在**的
/// 时刻；若 `create` 不失效，`PreparedVersion` 的五个分量（model / edit / epoch /
/// scope / keys）就可能全等 ⇒ `prepare_job` 早退 ⇒ **声音与界面永远停在旧版本**。
/// 用户在 Cubase 上看到的就是"分割后毫无反应"。
///
/// 断言两个原子值：`revision`（模型代次，也是 `refresh_host_geometry` 的早退判据，
/// 关系到新 region 能否拿到宿主 item GUID）与 `render_epoch`（快照代次）。
#[test]
fn creating_a_playback_region_advances_the_render_version() {
    let mut model = ModelHandle::new();
    model.document = identity_document(&["A"]);
    let before_revision = model.session.revision.load(Ordering::Acquire);
    let before_epoch = model.session.render_epoch.load(Ordering::Acquire);

    let mut sequence_identity = 0_u8;
    // SAFETY: 只作为不透明 model-ref 地址；下面 `create_playback_region` 只把它当
    // 键比较与登记（`as_raw() as usize`），从不解引用。地址在调用期间保持有效。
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

    // 【契约：回调只登记，收口点失效一次】见 `DocumentSession::note_content_invalidation`。
    // 这一段跑在宿主主线程上，逐个回调做全局失效会让任何在途的宿主枚举必然中途
    // 作废并退避 —— 一次粘贴 52 个 item 就是 52 次，用户看到的是"宿主卡住好久"。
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

/// **单槽位同步必须与全量重建逐项等价。**
///
/// 【为什么要有这条对拍】三个 ARA region 回调（`create` / `update` / `destroy`）
/// 从全量重建改成了 [`ModelHandle::sync_session_derived_slot`]：一次粘贴 52 个 item
/// 就是 52 次回调，全量重建在 104 条 region 上是 52 次"清空整表 + 逐条深拷贝"，
/// 全部跑在宿主泵消息的那条线程上。增量是对的，但"对"必须被证明 —— 两条路径写
/// 同一张表，任何一处分歧（漏删已销毁槽位、把已发布的 `ara-item-{guid}` 形态回退
/// 成 `ara-region-`）都会让界面凭过期 id 新建一条轨（"分割后多出一条轨"）。
#[test]
fn a_slot_sync_matches_a_full_rebuild() {
    /// 派生表的**规范形**：按 key 排序后的 `(key, 读数)`。
    ///
    /// 【为什么用 `Debug` 而不是逐字段比较】`AraPlaybackRegion` 全是标量与
    /// `String` 字段（`Debug` 由派生得到），整份 `Debug` 比较与逐字段比较等价，
    /// 而它不会在将来新增字段时悄悄漏比。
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
    // 槽位 1 已销毁（它的 key 不该出现在任何一张表里）；槽位 0 的身份已被
    // `remap_and_log` 升级成 item GUID 形态 —— 增量路径必须保住那个形态。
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

    // ① 存活槽位（key 33）的几何变了：只同步这一个槽位 == 全量重建。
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

    // ② 槽位 3（key 44）被销毁：增量必须把它从两张表里都删掉。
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

    // ③ 两条增量路径都不得把已发布的 item GUID 形态回退成 `ara-region-`。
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

/// 建一个只有一条 region 的模型，走**真实的**创建回调（不是直接改 `document`）。
///
/// 【为什么不直接改 `document`】直接改会绕开 `allocate_region` 的身份登记、
/// `clear_renderers()` 的版本推进与 `sync_session_derived_tables` 的派生表同步 ——
/// 而那三件事正是本轮要钉住的。既有 `a_host_split_*` 测试正是因为这个绕行，
/// 才没能发现"重算被跑 4 遍"。
fn model_with_one_region() -> (ModelHandle, u64) {
    let mut model = ModelHandle::new();
    model.document = identity_document(&["A"]);
    // 宿主是"先建源与轨、再建 region"，夹具里预置的那条 region 不属于本场景。
    model.document.playback_regions.clear();
    let mut sequence_identity = 0_u8;
    // SAFETY: 只作不透明 model-ref 地址；`create_playback_region` 只把它当键比较与
    // 登记（`as_raw() as usize`），从不解引用。地址在调用期间保持有效。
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

/// **被推迟的编辑收口之后，时间线必须仍然被发布。**
///
/// 【为什么这是问题二 2c 的回归】`endEditing` 在 content reader 存活时被推迟
/// （见 bridge 的 `pending_end_editing`），而它是**唯一**调用 `remap_and_log()`
/// 的地方。宿主不会为重发的同一个编辑会话再发送一次 `endEditing`，所以推迟
/// 之后必须由 `destroy_content_reader` / `enable_audio_source_samples_access` /
/// `notify_model_updates` 三个补跑点重新收口。任何一条没接上 ⇒ `remap_and_log`
/// 永不执行 ⇒ `document.timeline` 停在 `None` ⇒ `claimed_items` 保持 0 ⇒
/// 界面停在"等待宿主音频"。
///
/// 【为什么在模型层测】补跑点在 bridge 层，但它保护的不变量是模型层的：
/// "收口一次 ⇒ 时间线被发布一次"。这里钉住那个不变量，bridge 侧的补跑调用
/// 线由 `ara_entry` / controller 的日志与 T4 的重开测试覆盖。
#[test]
fn a_deferred_edit_close_still_publishes_the_timeline() {
    let (mut model, _key) = model_with_one_region();
    // 编辑会话开始：宿主在这一刻交付 region，但 reader 还活着。
    model.editing = true;
    model.session.editing_session.store(true, Ordering::Release);
    // 模型侧等到收口才更新时间线。
    assert!(
        model.timeline.is_none(),
        "收口前不得发布时间线（读者可能还在读旧图）"
    );

    // 收口（无论它由哪个补跑点触发，最终都走到这里）。
    // 直接用 `remap_and_log`（`end_editing` 的全部实质）加编辑标志复位，
    // 因为 `HostContentScope::unavailable()` 在测试里不可构造。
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

/// 同一份模型重复交付时**不重算**。
///
/// 【为什么必须钉住】实测 Cubase 15 的一次分割里同一份模型被算了 4 遍（日志
/// 22:20:54：同一条 `playback_region #0` 的映射读数连着出现 4 次）。每次重算都会
/// 重跑参数投影与宿主清单刷新、并可能失效渲染输入 —— 那是自动应用
/// "冻结 → 发布"窗口被自己打断、报 `Conflict: host model changed during automatic
/// apply` 的直接来源。
#[test]
fn end_editing_skips_the_remap_when_the_model_did_not_change() {
    let (mut model, _key) = model_with_one_region();
    // 还没发布过时间线 ⇒ 必须算。
    assert!(!model.remap_is_redundant());

    model.remap_and_log();
    assert!(model.timeline.is_some(), "首次重算必须发布时间线");
    assert!(
        model.remap_is_redundant(),
        "同一份模型再交付一次时，这次重算必须是冗余的"
    );

    // 真实编辑（几何变了）⇒ 必须重算。
    let mut state = 0_usize;
    let mut sequence_identity = 0_u8;
    // SAFETY: 同上，只作不透明 model-ref 地址。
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

/// 卡住的 rebind 请求必须跳过**投影**，但几何与 PCM 照常发布。
///
/// 【为什么这条必须留下】"投影被跳过"与"整份收口失败"在用户侧是两种完全不同的
/// 故障：前者"界面有反应、曲线不动"，后者"什么都不同步"。日志里那句
/// `ara.rebind.stuck` 是唯一的区分点，而它只在`needs_rebind` 挡住投影时发出。
///
/// 【为什么不断言日志内容】本测试床不捕获日志；断言靠的是可观察状态（时间线发布
/// 了、新几何生效了、`params` 没被写入）。日志的存在由那个**限流键**本身保证。
#[test]
fn a_stuck_rebind_request_skips_projection_and_says_so() {
    let (mut model, _key) = model_with_one_region();
    // 先正常收口一次，让时间线与 `remap_stamp` 就位。
    model.remap_and_log();
    assert!(model.timeline.is_some(), "夹具必须先能正常收口");
    // 用户给这条根轨画了一条曲线（权威：工程时间的 run）。
    model
        .session
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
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
    // 模拟一次"恢复身份对不上"：`reconcile` 失败 ⇒ 标记留在 true。
    model
        .session
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .needs_rebind = true;

    // 宿主做了一次真实编辑（几何变了）⇒ 收口必须跑，指纹必须推进。
    let mut state = 0_usize;
    let mut sequence_identity = 0_u8;
    // SAFETY: 只作不透明 model-ref 地址（同 `model_with_one_region`）。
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

    // 1) 时间线照常发布：几何与 PCM 不受参数投影影响。
    assert!(
        model.timeline.is_some(),
        "卡住时也必须继续发布时间线，否则用户连几何都看不到"
    );
    // 2) 新几何确实生效了 —— 证明"不是整份收口失败"。
    let start = model
        .session
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .as_ref()
        .and_then(|timeline| timeline.clips.first().map(|clip| clip.start_sec))
        .expect("发布时间线必须带 clip");
    assert!(
        (start - 0.1).abs() < 1e-6,
        "宿主的新几何必须已经发布（否则本用例测的就不是\"投影被跳过\"）：{start}"
    );
    // 3) 投影没跑：权威仍在，但 `params` 里没有被投影出来的新曲线。
    let edits = model
        .session
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits);
    assert!(
        !edits.authority.is_pristine(),
        "权威本身必须保留（跳过投影不等于丢掉曲线）"
    );
    assert!(
        edits.params.is_empty(),
        "投影被跳过 ⇒ params 不得被写入：这正是用户看到的\"参数线不动\""
    );
}

/// **一次批量收口只发布两次，而不是 N 次（WP-35）。**
///
/// 【为什么要钉住它】REAPER 的批量粘贴 / 删除对每个 Item 发一次
/// `beginEditing` … `endEditing`。每次收口都是一次不可抢占的全量重映射
/// （实测 17 ms），52 条就是 0.9 s 的宿主主线程占用 —— 这正是"粘贴后宿主
/// 卡住"的直接成分。合并窗口把"第一笔立即 + 其余 33 ms 内尾随一次"变成
/// 可断言的规则。
#[test]
fn a_burst_of_end_editing_collapses_into_one_trailing_publish() {
    let mut model = ModelHandle::new();
    let t0 = std::time::Instant::now();
    // 第一笔：窗口是空的 ⇒ 不合并（调用方会立即发布）。
    assert!(
        !model.defer_remap_if_recent(t0),
        "第一笔必须立即发布：ready 要靠它置真"
    );
    model.last_remap_at = Some(t0);
    // 紧随其后的 52 笔全部合并。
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
    // 超过上限之后不再合并：必须真的发布（否则连续编辑会把发布无限推迟）。
    assert!(
        !model.defer_remap_if_recent(
            t0 + MODEL_REMAP_MAX_DEFER + std::time::Duration::from_millis(1)
        ),
        "合并必须有上限"
    );
}

/// **幂等闸门跳过的是"重算"，不是"准备"（A5）。**
///
/// 【为什么必须单独钉住】Cubase 一次分割把同一份模型连送 4 遍，
/// `remap_is_redundant` 跳过后 3 遍的**重算**是对的（不要重复投影、不要
/// 重复失效渲染输入）。但跳过的如果顺带把 `prepare_renderers()` 也跳掉，
/// 就断了 `ready` 的唯一置真路径 —— `ready` 假会让 `ensure_loaded` 返回
/// `Conflict: host changed`，用户看到的就是"宿主编了但插件不同步"。
///
/// 这条用例把"幂等只作用于重算"变成可观察的事实：4 次收口，重算写的
/// `remap_stamp` 只有 1 次变化，而 `ready` 始终被刷新。
///
/// 【为什么不能像 `host_audio_state_tests` 那样持事务】`prepare_renderers`
/// **自己取文档事务**（`render/document.rs:1283`）。持着它调 `remap_and_log`
/// 就是当场自锁。那条测试持锁调的是 `invalidate_render_input` —— 它刻意
/// 不取事务，所以不受影响。这里改为**不持锁**跑完断言，只在可能残留后台
/// 任务时单独等一下。
#[test]
fn the_idempotence_gate_skips_the_remap_but_still_prepares_renderers() {
    let (mut model, _key) = model_with_one_region();
    // 带一个播放实例，`prepare_renderers` 才有对象可通知。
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

    // 同一份模型再交付三次：模型没变 ⇒ 每次都该被判为冗余。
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
    // 后台可能已排了准备任务；等它自行退出，避免与用例结尾的析构抢生命周期。
    owner.await_preparation_idle(std::time::Duration::from_secs(3));
}

/// **指纹不得因"region 没有分配到的身份 key"而退化。**
///
/// 【为什么必须钉住】`remap_fingerprint` 曾以 region key 起头并用 `?` 过滤 ——
/// 而直接构造 `playback_regions`（恢复路径、夹具）不经过 `allocate_region`，
/// `region_keys` 是空的。那些行会被整个丢掉，指纹退化成"空 == 空"，于是**真实变化
/// 被当成没变**、重算被跳过（`persisted_b_edits_follow_host_identity_…` 因此失败）。
/// 一个"会漏掉输入"的幂等判据比不去重更危险。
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
    // 丢掉一条 region：指纹必须变，重算不得被跳过。
    model.destroyed_regions.insert(0);
    assert!(!model.remap_is_redundant(), "真实变化不得被去重吞掉");
}

/// **宿主分割的端到端形状：`destroy(父) + create(左) + create(右)`。**
///
/// 【为什么这是本轮最关键的测试缺口】此前的分割测试（`a_host_split_registers_…`）
/// **手工构造 `lineage_frame` + 直接改 `document.playback_regions` + 直调
/// `register_host_split_lineage()`**，绕过了三个回调本身 —— 也就绕过了每次
/// `clear_renderers()` 的版本推进、`allocate_region` 的身份登记与
/// `sync_session_derived_tables` 的派生表同步。用户报的"分割后报错 / 片段消失"
/// 恰恰发生在这些被绕过的部分里。
///
/// 本用例驱动**真实的回调序列**，并断言：
///   1. 两个半段都出现在映射出的时间线里（"片段消失"）；
///   2. 父段身份已从派生表消失；
///   3. 每个 mutation 都失效了渲染版本（否则声音停在旧版本）；
///   4. 收口后的第二次交付同一模型被识别为冗余（"重算被跑 4 遍"）。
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
    // SAFETY: 只作不透明 model-ref 地址（同 `model_with_one_region`）。
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();

    // 1) 宿主销毁父段。
    PlaybackRegions::destroy_playback_region(&mut model, 0_usize);
    // 2) 宿主新建两个相邻半段（源窗 [0,0.25) 与 [0.25,0.5)，播放位置相邻）。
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

    // 【契约：一批 mutation 收敛成一次失效】三个回调都只登记；收口点做一次。
    // 逐条失效会让每一次 `create` 都推进 `revision`，而任何在途的宿主枚举
    // **必然**在中途作废 —— 那正是"分割 / 粘贴之后宿主卡住"的机理。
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

    // 3) 模型真的变了 ⇒ 这一次收口不许被去重跳过。
    assert!(!model.remap_is_redundant());
    model.remap_and_log();
    assert!(model.remap_is_redundant());

    // 4) 两个半段都必须在；父段必须已经不在派生表里。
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

/// **宿主重复交付同一份几何**时不得失效渲染版本。
///
/// 【为什么用容差而不是 `!=`】宿主折算工程速率后会把同一份几何重复回调，两个数可能
/// 只差最后几位。`!=` 会把这种回调判成变化 ⇒ 每次回调都 `clear_renderers()` ⇒
/// `revision` / `render_epoch` 反复推进 ⇒ 用户每次拖动都撞一串 "Conflict: host changed"。
#[test]
fn redelivering_the_same_geometry_does_not_invalidate_the_render_version() {
    let (mut model, _key) = model_with_one_region();
    let mut state = 0_usize;
    let mut sequence_identity = 0_u8;
    // SAFETY: 只作不透明 model-ref 地址（同 `model_with_one_region`）。
    let sequence_ref = unsafe {
        ara2_bridge::core::ModelRef::from_raw(
            (&raw mut sequence_identity).cast::<std::ffi::c_void>(),
        )
    }
    .unwrap();

    let before_revision = model.session.revision.load(Ordering::Acquire);
    let before_epoch = model.session.render_epoch.load(Ordering::Acquire);

    // 完全相同的几何。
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

    // 只差最后几位的几何（宿主折算工程速率的典型表现）。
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

    // 真实移动：必须失效。
    let moved =
        PlaybackRegionProperties::for_ara2(0, 0.0, 0.5, 0.25, 0.5, sequence_ref, None, None)
            .unwrap();
    PlaybackRegions::update_playback_region(&mut model, &mut state, moved).unwrap();
    // 回调只登记；收口点才真的失效（见 `note_content_invalidation`）。
    assert!(model.session.flush_content_invalidation());
    assert!(
        model.session.revision.load(Ordering::Acquire) > before_revision,
        "真实编辑必须失效渲染版本，否则声音停在旧位置"
    );
}

/// 保存后新建图的序号不可决定旧编辑归属；共同source由真正modification身份区分。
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
    // 这里只保留已编辑B，模拟B renderer的局部视图。
    client.tracks.remove(0);
    let mut view = host.clone();
    view.tracks.remove(0);
    *model
        .session
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits) =
        crate::state_channel::EditState::default()
            .merge(&view, &client, 0)
            .unwrap();
    // 同live图中删A区间，但B的会话slot不压缩。
    model.destroyed_regions.insert(0);
    model.remap_and_log();
    let bytes = model
        .session
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .encode()
        .unwrap();
    for order in [vec!["B"], vec!["B", "A"]] {
        let mut reopened = ModelHandle::new();
        reopened.document = identity_document(&order);
        reopened
            .session
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
            .restore(&bytes)
            .unwrap();
        reopened.remap_and_log();
        let mut timeline = reopened.timeline().unwrap().clone();
        reopened
            .session
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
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

/// move 到别的 sequence 时几何与成员表必须一起迁移，旧 editor 不能继续播放。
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

/// 实际授权/撤权回调必须更新源表，内容版本刷新后不能继续持旧 PCM。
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
    // SAFETY: 稳定 fixture 保留到 clients 与模型授权 scope 释放。
    let clients = unsafe { HostClients::from_raw(&host, ApiGeneration::V2Final) }.unwrap();
    let mut identity = 0_u8;
    // SAFETY: 仅作为不透明宿主源身份，存活到全部回调结束。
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

/// **源从 undo 历史恢复时必须重读 PCM。**
///
/// 【为什么这是问题三的回归】旧实现只在 `deactivate == true` 时刷新；重新激活
/// （`false`）什么都不做，源永远停在"已停用 + 无 PCM"，界面显示"正在等待宿主
/// 完成音频分配"。后台/前台切换若走 undo 停用路径，就是这个形状。
#[test]
fn a_source_deactivated_for_undo_is_restored_on_reactivation() {
    use ara2_bridge::plugin::{HostAudioSourceRef, HostClients};
    let mut model = ModelHandle::new();
    model.document = identity_document(&["B"]);
    model.document.audio_sources[0].sample_count = 4;
    let mut fixture = crate::test_host::HostFixture::new(vec![vec![0.1, 0.2, 0.3, 0.4]]);
    let host = fixture.instance();
    // SAFETY: fixture 与不透明源身份保留到所有 scope 被释放。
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

/// **重新授权访问不得重读同一份缓存 PCM**（WP-6）。
///
/// 宿主每次批量编辑/撤销都会 enable → disable 抖动；disable 只撤渲染权威、保留
/// 编辑侧副本。重新 enable 时必须把这份 Arc 直接放回渲染权威并置 Published，
/// 不再走 `SourceRead::start` 整份重读后再被同代判定丢弃。
#[test]
fn a_re_access_re_admits_the_cached_pcm_without_reading_again() {
    use crate::render::document::SourceState;
    use ara2_bridge::plugin::{HostAudioSourceRef, HostClients};
    let mut model = ModelHandle::new();
    model.document = identity_document(&["B"]);
    model.document.audio_sources[0].sample_count = 4;
    let mut fixture = crate::test_host::HostFixture::new(vec![vec![0.1, 0.2, 0.3, 0.4]]);
    let host = fixture.instance();
    // SAFETY: fixture 与不透明源身份保留到所有 scope 被释放。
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

/// head/tail 快照不在 region 回调里逐个重建，而是在收口时合并安装（WP-6）。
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

/// 宿主**不**按 leaf-first 销毁时，整个文档的身份仍然必须被撤销。
///
/// 【为什么这是问题二的兜底回归】`PluginRuntime::destroy` 旧实现在"图非空"时
/// **整份放弃**：一个 region 都没销毁 ⇒ `destroy_document` 不执行 ⇒
/// `remove_document` 不执行 ⇒ 进程级表里留下死文档的 key。下一次文档在同一批
/// 宿主管道域地址上 `create_playback_region` 直接撞 `DuplicateRegion`，
/// 宿主从此不再交付任何 region，界面停在"等待宿主音频"。
///
/// 兜底路径（T5 的强制销毁）保证"尽力销毁后一定调 destroy_document"；
/// 而 `Drop`（模型直接释放、连 `destroy_document` 都没走）也必须撤销。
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
        // 故意**不**调 `destroy_playback_region`：region 一直活着。
    }
    assert!(
        region_owners().lock_or_recover().owner_of(key).is_none(),
        "模型释放必须撤销文档身份，否则下一次文档会被遗留 key 卡住"
    );
    assert_ne!(document_id, 0, "文档身份必须非零（0 是无效身份）");
    // 被撤销的 key 可以被新文档认领。
    let replacement = ModelHandle::new();
    assert_eq!(
        region_owners()
            .lock_or_recover()
            .register(key, replacement.document_id, 0),
        Ok(())
    );
}

/// 实际模型销毁回调必须撤销索引，slot 表测试不能替代这个接线检查。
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

/// 旧文档 Drop 的兜底不能撤销已被新文档复用地址的身份。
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

/// 重开工程时宿主会复用同一批 region 地址，而上一份文档可能没有走完销毁。
///
/// 【为什么必须是这条语义】这正是用户报的"重开只显示等待宿主音频、删掉插件再
/// 添加就好"：key 是宿主持有的指针值，不按 leaf-first 销毁时遗留 key 一直留在
/// 进程级表里；判成 `DuplicateRegion` 会让 `create_playback_region` 回 null，
/// 宿主从此不再交付任何 region。删除插件让宿主重建 FX 槽、拿到不同指针值，
/// 所以"删了再加就好"——这条测试把那个可Observable的事实钉住。
#[test]
fn a_reopened_document_reclaims_the_previous_documents_region_key() {
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    let old = ModelHandle::new();
    region_owners()
        .lock_or_recover()
        .register(key, old.document_id, 7)
        .unwrap();
    // `old` 必须一直活着，否则它的 Drop 会把 key 撤销掉，这条语义就测不到了。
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
    // 同一份文档内的重复仍然是真错误。
    assert_eq!(
        region_owners()
            .lock_or_recover()
            .register(key, reopened.document_id, 1),
        Err(crate::render::ownership::OwnershipError::DuplicateRegion)
    );
}

/// 宿主移动与拉伸更新必须替换现存区间，不能新增重复 clip 或忽略更新。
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

/// 删除区域后摘要和时间线只能包含存活区域，避免切片或撤销留下幽灵 clip。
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

/// **宿主 tempo map 的位置查询与四分音符→秒换算必须正确。**
///
/// 【为什么这是回归测试】此前 `probe_host_musical_content` 只把条数记进日志，插件
/// 只用 VST3 的单点 tempo —— 带 tempo map 的工程里，小节/拍网格只有 playhead 处对。
/// 现在真读：tempo 点给出 `(秒, 四分音符)`，BPM 由相邻两点推出；而拍号点**只给
/// 四分音符位置**，必须用 tempo 分段折成秒才能落到时间线上。
#[test]
fn host_tempo_and_bar_signatures_resolve_by_position() {
    // 120 BPM 一段：每四分音符 0.5 秒。四分音符 0 → 0.0 s，4 → 2.0 s。
    let raw = vec![(0.0, 0.0, 120.0), (2.0, 4.0, 120.0)];
    assert_eq!(quarters_to_seconds(&raw, 0.0), Some(0.0));
    assert_eq!(quarters_to_seconds(&raw, 2.0), Some(1.0));
    assert_eq!(quarters_to_seconds(&raw, 4.0), Some(2.0));
    // 末点之后按最后一段速度外推：四分音符 6 → 3.0 s。
    assert_eq!(quarters_to_seconds(&raw, 6.0), Some(3.0));
    // 首点之前夹到首点。
    assert_eq!(quarters_to_seconds(&raw, -1.0), Some(0.0));
    // 没有 tempo 点时无从换算。
    assert_eq!(quarters_to_seconds(&[], 1.0), None);

    let map = HostTempoMap {
        tempo: vec![(0.0, 120.0), (2.0, 60.0)],
        meter: vec![(0.0, 4, 4), (2.0, 3, 4)],
    };
    // 取"不晚于该时刻的最后一个点"。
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

/// **mutation 回调必须立刻更新 session 的派生表，不等 `endEditing`。**
///
/// 【为什么这是回归测试】`regions` / `clip_ids` 此前**只**由 `remap_and_log` 重写，
/// 而它只跑在 `end_editing`。于是宿主在收口之前来读这两张表时，拿到的是上一代图 ——
/// 渲染路径报 `missing assigned clip identity`、工作区投影漏掉新片段，用户看到
/// "编辑操作不更新 ARA"。
///
/// 桥接层的 `end_editing` 在 `content_readers` 非空时还会直接 return（长时间播放时
/// 几乎总是如此），所以"等收口"并不总会发生。
#[test]
fn a_destroyed_region_leaves_the_session_tables_before_end_editing() {
    let mut model = ModelHandle::new();
    model.document = hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap();
    // 手动登记一个 key（`allocate_region` 在 create 时做，这里直接构造同一形状）。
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

    // 销毁它 —— **不**调 `remap_and_log`，模拟"宿主还没收口就来读"。
    PlaybackRegions::destroy_playback_region(&mut model, 0);
    assert!(
        !session.regions.lock_or_recover().contains_key(&4242),
        "派生表必须在销毁那一刻就反映新图，不能等 endEditing"
    );
    assert!(
        !session.clip_ids.lock_or_recover().contains_key(&4242),
        "clip_ids 同理：它已按 key 逐条清理，派生表不能把它加回来"
    );

    // 而身份仍然可由 key 派生（B1 的降级路径），不会变成致命错误。
    assert_eq!(
        session.clip_id_for(4242).as_deref(),
        Some("ara-region-4242")
    );
}

/// **被销毁的 region sequence 必须从派生表里消失。**
///
/// 【为什么这是回归测试】`destroy_region_sequence` 此前落 trait 默认空实现，
/// 而 `region_sequences` 是 push-only 的：宿主删除一条轨道后，它的身份与
/// `params_by_root_track` 条目一直留到文档关闭 —— 用户看到插件里有一条已经
/// 不存在的轨，且它的参数还在参与渲染。
///
/// 【为什么不走 `create_region_sequence`】`CreateContext` 由桥接层在真实回调时构造，
/// 测试里无法合成（它持有运行时的借用）。这里直接摆出"创建之后"的状态，只验销毁。
#[test]
fn a_destroyed_region_sequence_leaves_the_session_tables() {
    let mut model = ModelHandle::new();
    let session = model.session();
    // 摆出"宿主创建了两条序列"之后的状态：`sequence_track_index` 有两条键。
    session
        .sequence_track_index
        .lock_or_recover()
        .insert(0xAAAA, 0);
    session
        .sequence_track_index
        .lock_or_recover()
        .insert(0xBBBB, 1);
    model.sequence_persistent_ids = vec![(0xAAAA).to_string(), (0xBBBB).to_string()];
    // T7 的原料：`region_sequence_of` **首选**按 `sequence_model_ref` 解析，
    // 所以"销毁"必须同时从 ref 表与反向表里抹掉，否则存活 region 会继续
    // 解析到这个语义已变的槽位（"分割后多出一条轨"）。
    model.document.sequence_refs = vec![0xAAAA, 0xBBBB];
    model.sequence_index_by_model_ref.insert(0xAAAA, 0);
    model.sequence_index_by_model_ref.insert(0xBBBB, 1);

    // 销毁下标 0 的那条：键 0xAAAA 与下标 0 都必须消失，下标 1 的必须留下。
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

/// 首次映射就失败后，`ready` 必须能在**下一次**成功编辑上自愈，而不是砖化。
///
/// 【为什么必须走生产路径】此前已有的用例手动 `ready.store(true)` 绕过
/// `prepare_renderers` —— 那只证明"标志能被置真"，没证明"失败之后还能自己回来"。
///
/// 【为什么不再用"声明数量对不上"当致命触发】该输入现在按顺序归属**成功映射**
/// （见 `region_sequence_of`），不再整份失败 —— 因此这里改为钉住新的、更重要的性质：
/// 归属信息缺失时**不砖化实例**，片段照常发布且 `ready` 为真。
#[test]
fn missing_sequence_attribution_publishes_clips_without_bricking_the_instance() {
    use std::sync::atomic::Ordering;

    let mut model = ModelHandle::new();
    // 声明 1 条 region，扁平列表却有 2 条，且都缺 `regionSequenceIndex` ⇒
    // 多出来的 region 归到首条序列，映射成功（宿主不填 count 也要能显示片段）。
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

/// 已销毁的槽位必须被**复用**：长会话里三份结构不得随"编辑次数"无界增长。
#[test]
fn destroyed_region_slots_are_reused_instead_of_growing_the_vectors() {
    // 用**存活**的堆地址作键，避免与并行运行的其他用例在进程级 `region_owners`
    // 上撞车（那里按 key 唯一登记）。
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

    // 销毁中间一个：下标不压缩（存活 region 的身份不变），槽位 1 进入待复用集合。
    PlaybackRegions::destroy_playback_region(&mut model, 1);
    assert_eq!(model.destroyed_regions, HashSet::from([1_usize]));
    assert_eq!(model.region_keys.len(), 3, "销毁不得压缩下标");

    // 再建一个：必须复用槽位 1，而不是把向量撑到 4。
    let index = model
        .allocate_region(key(3), AraPlaybackRegion::default())
        .unwrap();
    assert_eq!(index, 1);
    assert_eq!(model.region_keys.len(), 3, "槽位复用不得增长向量");
    assert_eq!(model.document.playback_regions.len(), 3);
    assert!(model.destroyed_regions.is_empty());
    // 复用的是**销毁过的**槽位；存活 region 的键一个都没动。
    assert_eq!(model.region_keys[0], key(0));
    assert_eq!(model.region_keys[1], key(3));
    assert_eq!(model.region_keys[2], key(2));
}

/// **没有 `endEditing` 时，`notifyModelUpdates` 也必须能发布模型。**
///
/// 【为什么这是问题二的回归】宿主在工程加载/后台恢复时可能直接重建图却不发
/// begin/end。`model_dirty` + `flush_pending_model_updates` 是那条通路的收口点；
/// 没有它，`document.timeline` 永远是 None，region→item 认领与参数恢复全部停住。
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

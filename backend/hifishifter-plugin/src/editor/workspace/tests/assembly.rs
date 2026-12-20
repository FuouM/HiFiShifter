use super::*;
use hifishifter_plugin_core::sync;

/// **回归：缺宿主几何的委托淡化必须降级，而不是让整份合成失败。**
///
/// 【为什么这是回归测试】宿主几何在 ARA-only 宿主上**恒缺**（没有原生扩展就没有
/// `D_FADE*LEN`）。此前 `project_audio_fades_locked` 直接 `?` 上抛，经
/// `ara_render_input` 让整条 renderer 永远不发布快照 —— Studio One / Cubase /
/// Nuendo / Logic 上只要有一个内容淡化，**整轨彻底静音**。而"某一段的淡化长度取不到"
/// 只是局部信息缺失：保留 ARA 自己声明的淡化，其余照常渲染。
#[test]
fn a_delegated_fade_without_host_geometry_degrades_instead_of_failing() {
    use hifishifter_ara::mapping::AraPlaybackRegion;
    let model = ModelHandle::new();
    let document = model.session();
    // 一个已认领的 clip：`clip_ids` 把 region key 映射到它的 id。
    let key = 0x5150_u64;
    document
        .clip_ids
        .lock_or_recover()
        .insert(key, "clip-a".into());
    let mut region = AraPlaybackRegion::default();
    region.audio_source_persistent_id = "ara://source".into();
    region.has_content_based_fade_at_head = true;
    region.has_content_based_fade_at_tail = true;
    document.regions.lock_or_recover().insert(key, region);

    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"t","name":"T","order":0}],
        "clips":[{"id":"clip-a","track_id":"t","name":"c","start_sec":0,"length_sec":1,
                  "takes":[{"id":"take","source_path":"ara://source"}]}],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }

    // 没有任何 renderer owner ⇒ 宿主几何表为空，正是 ARA-only 的形状。
    let edits = crate::state_channel::EditState::default();
    let outcome = document.project_audio_fades_locked(&mut timeline, &edits);
    assert!(
        outcome.is_ok(),
        "缺宿主几何只能是局部降级，不能让整份合成失败：{outcome:?}"
    );
    document.close();
    drop(model);
}

/// **回归：装配的 spans 必须能独立供给媒体身份。**
///
/// 【为什么这是用户报障的可执行形式】新粘贴的 item 先出现在宿主清单里，而
/// `region_items`（region key → item GUID 的**几何**换算边）要等几何缓存、
/// change count、region 唯一匹配同时成立才写得上。那段窗口里旧实现的
/// `pcm_by_item` 是空的 ⇒ 已经画在画布上的占位拿不到媒体身份 ⇒ 用户看到
/// "正在等待宿主完成音频分配"，直到重新加载。
///
/// 装配器**已经算出来**了同一条边（`assembly_spans`），它才是稳定来源。
#[test]
fn assembly_spans_supply_media_identity_without_region_items() {
    use hifishifter_kernel::editor::assembly::RegionRow;
    let document = DocumentSession::new(40_010);
    assert!(
        document.item_source_pairs().is_empty(),
        "夹具必须先是一个没有任何映射的文档"
    );
    // 【用唯一写入口】装配输入只能通过 `replace_region_rows` 家族写入（静态门禁
    // 钉住"没有第二个写者"）。这条用例要的是"表里有行、但没有登记变化"这个形状，
    // 所以走测试专用的那一个。
    document.install_region_rows_unmarked(
        vec![RegionRow {
            key: 0x77,
            clip_id: "ara-item-{SPAN}".into(),
            track_id: "track".into(),
            start_sec: 0.0,
            duration_sec: 1.0,
            source_start_sec: 0.0,
            source_end_sec: 1.0,
            playback_rate: 1.0,
            name: "span".into(),
            source_id: "ara://span-source".into(),
            modification_id: "mod".into(),
            source_sample_rate: 48_000.0,
            source_duration_sec: 1.0,
            source_channels: 2,
            degenerate: false,
        }],
        vec![],
    );
    document
        .assembly_spans
        .lock_or_recover()
        .insert("ara-item-{SPAN}".into(), vec![0]);
    // region_items 故意保持为空：这正是粘贴后那几百毫秒的形状。
    assert!(document.region_items_snapshot().is_empty());
    assert_eq!(
        document.item_source_pairs(),
        vec![("{SPAN}".to_owned(), "ara://span-source".to_owned())],
        "装配 spans 必须能独立给出 item → 源 的显示边"
    );
    document.close();
}

/// **回归：映射侧的边仍然是回退，且与装配冲突时以装配为准。**
#[test]
fn region_items_remain_the_fallback_media_edge() {
    use hifishifter_ara::mapping::AraPlaybackRegion;
    let document = DocumentSession::new(40_011);
    let key = 0x88_u64;
    let mut region = AraPlaybackRegion::default();
    region.audio_source_persistent_id = "ara://mapped".into();
    document.regions.lock_or_recover().insert(key, region);
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(key, "{MAPPED}".into());
    assert_eq!(
        document.item_source_pairs(),
        vec![("{MAPPED}".to_owned(), "ara://mapped".to_owned())],
        "没有装配结果时映射边必须照旧生效（ARA-only 宿主走的就是这一支）"
    );
    document.close();
}

/// **回归：先画占位、后装配出源 —— 占位必须被升级，而不是永远等下去。**
///
/// 【为什么这条是用户报障的原形】REAPER 里复制/粘贴一个 item 时，清单先看到新
/// item（`present_host_inventory` 于是先造了一条无源占位），装配器在下一个安全点
/// 才产出有源 clip。旧实现只在 `timeline.clips` **找不到**这条 id 时才用装配结果，
/// 于是占位永久保留 —— 界面一直显示"正在等待宿主完成音频分配"，只有重新加载
/// （`workspace_timeline_locked` 直接给完整装配结果）才恢复。
#[test]
fn a_pending_placeholder_adopts_the_assembled_source() {
    let document = DocumentSession::new(40_012);
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.start_sec = 0.0;
    item.geometry.duration_sec = 1.0;
    item.geometry.item_id = "{PASTE-1}".into();
    track.items = vec![item.clone()];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(guid, track);

    // ① 第一轮：装配还没有这条 clip ⇒ 只能画无源占位。
    let mut editor = TimelineState::default();
    document.present_host_inventory(&mut editor, "");
    let id = format!("ara-item-{}", item.geometry.item_id);
    assert_eq!(editor.clips.len(), 1);
    assert_eq!(editor.clips[0].id, id);
    assert!(
        editor.clips[0].source_path.is_none(),
        "夹具前提：第一轮必须是占位（装配还没产出这条 clip）"
    );

    // ② 装配完成：同一条 item 已经有源。
    let row = crate::host::geometry::item_row_from_host(&item, "track");
    let mut assembled =
        hifishifter_kernel::editor::assembly::clip_for_item(&row, "track", None).unwrap();
    assembled.track_id = "track".into();
    for take in &mut assembled.takes {
        take.source_path = Some("ara://pasted".into());
    }
    assembled.normalize_takes();
    let mut host_timeline = TimelineState::default();
    host_timeline.clips.push(assembled);
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(host_timeline);

    // ③ 下一轮清单刷新必须把它升级成有源 clip。
    document.present_host_inventory(&mut editor, "");
    assert_eq!(editor.clips.len(), 1, "升级不得再造一条副本 clip");
    assert_eq!(
        editor.clips[0].source_path.as_deref(),
        Some("ara://pasted"),
        "占位必须采用装配结果里的媒体身份，否则界面永远显示“正在等待宿主完成音频分配”"
    );

    // ④ 宿主媒体分类也必须跟着变成 ready。
    //
    // 【为什么手工拼载荷】`Clip::source_path` 是 `skip_serializing` 的内存投影
    // （权威值在 take 上），生产路径的载荷由 take 补出这一层；这里按同一形状拼。
    let mut payload = serde_json::json!({"clips": editor
            .clips
            .iter()
            .map(|clip| {
                serde_json::json!({
                    "id": clip.id,
                    "source_path": clip.active_take().source_path,
                    "takes": clip.takes,
                })
            })
            .collect::<Vec<_>>()});
    document.decorate_host_media_locked(&mut payload, "");
    assert_eq!(
        payload["clips"][0]["host_media"], "ready",
        "媒体身份补上之后，逐 clip 分类不能还停在 pending"
    );
    document.close();
}

/// **安全底线：active take 对不上时一个字段都不借。**
///
/// 把另一条 take 的采样挂上来是**听不见的错**（渲染读的是同一条 source_path）；
/// 占位则是看得见的。`authorized_takes` 与 `choose_link` 已经按这条纪律写了，
/// 装配侧的补位必须沿用同一条。
#[test]
fn adoption_never_borrows_across_a_take_switch() {
    let mut placeholder: hifishifter_kernel::state::Clip =
        serde_json::from_value(serde_json::json!({
            "id": "ara-item-{X}", "track_id": "track", "name": "p",
            "start_sec": 0.0, "length_sec": 1.0,
            "takes": [{"id": "take-host", "source_start_sec": 0.0, "source_end_sec": 1.0}]
        }))
        .unwrap();
    placeholder.normalize_takes();
    let mut assembled: hifishifter_kernel::state::Clip =
        serde_json::from_value(serde_json::json!({
            "id": "ara-item-{X}", "track_id": "track", "name": "a",
            "start_sec": 0.0, "length_sec": 1.0,
            "takes": [{"id": "take-other", "source_path": "ara://wrong",
                       "source_start_sec": 0.0, "source_end_sec": 1.0}]
        }))
        .unwrap();
    assembled.normalize_takes();
    let adopted = adopt_assembled_media(&mut placeholder, Some(&assembled), &|id: &str| {
        id.to_owned()
    });
    assert!(!adopted, "active take 不同就不许借");
    assert!(
        placeholder.source_path.is_none(),
        "宁可显示占位，也不能把另一条 take 的采样挂上来"
    );
}

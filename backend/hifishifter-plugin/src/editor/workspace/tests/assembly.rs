use super::*;
use hifishifter_plugin_core::sync;

/// **Regression: a delegated fade without host geometry must degrade, not fail the whole
/// synthesis.** Host geometry is always absent on ARA-only hosts; keep ARA's own fade info.
#[test]
fn a_delegated_fade_without_host_geometry_degrades_instead_of_failing() {
    use hifishifter_ara::mapping::AraPlaybackRegion;
    let model = ModelHandle::new();
    let document = model.session();
    // A claimed clip: `clip_ids` maps the region key to its id.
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

    // No renderer owner => empty host geometry table, the ARA-only shape.
    let edits = crate::state_channel::EditState::default();
    let outcome = document.project_audio_fades_locked(&mut timeline, &edits);
    assert!(
        outcome.is_ok(),
        "缺宿主几何只能是局部降级，不能让整份合成失败：{outcome:?}"
    );
    document.close();
    drop(model);
}

/// **Regression: assembly spans alone must supply the media identity.** A freshly pasted item
/// appears in the inventory before `region_items` is written; `assembly_spans` already holds the
/// same edge and is the stable source.
#[test]
fn assembly_spans_supply_media_identity_without_region_items() {
    use hifishifter_kernel::editor::assembly::RegionRow;
    let document = DocumentSession::new(40_010);
    assert!(
        document.item_source_pairs().is_empty(),
        "夹具必须先是一个没有任何映射的文档"
    );
    // Assembly input is written only via the `replace_region_rows` family (a static gate pins
    // "no second writer"); this case needs "rows present, no change registered", so it uses the
    // test-only variant.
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
    // `region_items` stays empty on purpose: the shape of the few hundred ms after a paste.
    assert!(document.region_items_snapshot().is_empty());
    assert_eq!(
        document.item_source_pairs(),
        vec![("{SPAN}".to_owned(), "ara://span-source".to_owned())],
        "装配 spans 必须能独立给出 item → 源 的显示边"
    );
    document.close();
}

/// **Regression: the mapping-side edge is still a fallback, and assembly wins on conflict.**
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

/// **Regression: placeholder first, sourced assembly later: the placeholder must be upgraded.**
/// The old code used the assembly result only when `timeline.clips` lacked the id, so the
/// placeholder stayed until a reload.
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

    // 1. Round one: assembly has no such clip yet => only a source-less placeholder.
    let mut editor = TimelineState::default();
    document.present_host_inventory(&mut editor, "");
    let id = format!("ara-item-{}", item.geometry.item_id);
    assert_eq!(editor.clips.len(), 1);
    assert_eq!(editor.clips[0].id, id);
    assert!(
        editor.clips[0].source_path().is_none(),
        "夹具前提：第一轮必须是占位（装配还没产出这条 clip）"
    );

    // 2. Assembly done: the same item now has a source.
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

    // 3. The next inventory refresh must upgrade it to a sourced clip.
    document.present_host_inventory(&mut editor, "");
    assert_eq!(editor.clips.len(), 1, "升级不得再造一条副本 clip");
    assert_eq!(
        editor.clips[0].source_path().as_deref(),
        Some("ara://pasted"),
        "占位必须采用装配结果里的媒体身份，否则界面永远显示“正在等待宿主完成音频分配”"
    );

    // 4. The host media category must become ready too.
    //
    // Payload is built by hand: `Clip::source_path` is a `skip_serializing` projection (the
    // authority is on the take); production fills that layer from the take.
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

/// **Safety floor: lend no field when the active take does not match.** A wrong take's samples
/// are an inaudible error; a placeholder is visible (same rule as `choose_link`).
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
        placeholder.source_path().is_none(),
        "宁可显示占位，也不能把另一条 take 的采样挂上来"
    );
}

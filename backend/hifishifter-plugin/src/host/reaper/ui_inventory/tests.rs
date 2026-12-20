use super::*;
use hifishifter_plugin_core::sync::{self, MutexExt};

/// Invariant I4: when no take of an item is readable, that item degrades and the inventory never
/// panics. Authorisation revoked mid-enumeration (a normal condition) left an empty take table
/// that the old code indexed. Expected: `Ok` with the item absent, not `Err`, not a panic.
#[test]
fn ui_inventory_never_indexes_an_empty_take_table() {
    let fixture = super::super::MockHost::new();
    fixture.enable_media();
    fixture.inventory_enabled.set(true);
    let host = Arc::new(fixture.client());
    // Shape 1: no multi-take interface and the active-take fallback read fails too.
    fixture.bad_guid.set(true);
    let single = host.ui_track(&|| true);
    // Shape 2: a multi-take interface exists but every take is unreadable.
    fixture.enable_takes(2);
    let multi = host.ui_track(&|| true);
    fixture.bad_guid.set(false);
    for (label, outcome) in [("single-take", single), ("multi-take", multi)] {
        let track = outcome.unwrap_or_else(|error| {
            panic!("{label}: 一份读不出 take 的清单必须降级，而不是整轨失败: {error}")
        });
        assert!(
            track.items.is_empty(),
            "{label}: 读不出内容的 item 必须被跳过，而不是拿别人的几何顶替"
        );
    }
    // After recovery the fixture enumerates completely: no sticky state.
    let recovered = host.ui_track(&|| true).expect("授权恢复后清单必须重新完整");
    assert_eq!(recovered.items.len(), 1, "恢复后那一条 item 必须回来");
}

/// The display inventory keeps muted items and empty tracks and performs no audio source reads.
#[test]
fn ui_inventory_keeps_muted_item_and_empty_track_without_audio_assignments() {
    let fixture = super::super::MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.clear_markers();
    fixture.inventory_enabled.set(true);
    fixture.set_value("B_MUTE", 1.);
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    assert_eq!(track.items.len(), 1);
    assert!(track.items[0].geometry.muted);
    let document = crate::render::document::DocumentSession::new(9876);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track.clone());
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(timeline.tracks.len(), 1);
    assert_eq!(timeline.clips.len(), 1);
    assert!(timeline.clips[0].muted);
    assert!(
        timeline.clips[0].source_path().is_none(),
        "显示占位不得未经ARA授权读取文件PCM"
    );
    fixture.inventory_empty.set(true);
    let empty = host.ui_track(&|| true).unwrap();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(empty.guid.clone(), empty);
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(timeline.tracks.len(), 1);
    assert!(timeline.clips.is_empty());
    document.close();
}

/// Every enumerated take appears in the inventory with exactly one active.
#[test]
fn take_inventory_lists_every_take_with_distinct_identities() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(2);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    assert_eq!(track.items.len(), 1);
    let takes = &track.items[0].takes;
    assert_eq!(takes.len(), 3, "3 个 take 必须全部出现");
    assert_eq!(
        takes.iter().filter(|take| take.active).count(),
        1,
        "active take 恰好一个"
    );
    let ids: std::collections::BTreeSet<_> = takes
        .iter()
        .map(|take| take.geometry.take_id.clone())
        .collect();
    assert_eq!(ids.len(), 3, "每个 take 的身份必须不同");
    assert!(
        takes
            .iter()
            .all(|take| take.geometry.item_id == track.items[0].geometry.item_id),
        "同一 item 的 take 共享 item 身份"
    );
    // The active take's geometry is the item's authoritative geometry.
    let active = takes.iter().find(|take| take.active).unwrap();
    assert_eq!(active.geometry.take_id, track.items[0].geometry.take_id);
}

#[test]
fn take_inventory_follows_the_host_when_takes_are_added() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    assert_eq!(host.ui_track(&|| true).unwrap().items[0].takes.len(), 1);
    fixture.enable_takes(3);
    assert_eq!(host.ui_track(&|| true).unwrap().items[0].takes.len(), 4);
}

#[test]
fn take_inventory_rejects_an_out_of_budget_take_count() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    fixture.take_count_override.set(Some(MAX_TAKES + 1));
    let host = Arc::new(fixture.client());
    let error = host.ui_track(&|| true).err().expect("越界数量必须被拒绝");
    assert!(error.contains("take inventory budget"), "{error}");
}

/// The host-reported direction is passed through; when unreadable it plays forward.
#[test]
fn take_direction_is_reported_only_when_the_host_answers() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    fixture.section_reports.set(true);
    fixture.take_reversed.set(true);
    let host = Arc::new(fixture.client());
    assert!(host.ui_track(&|| true).unwrap().items[0].takes[0].reversed);

    fixture.take_reversed.set(false);
    assert!(!host.ui_track(&|| true).unwrap().items[0].takes[0].reversed);

    // No answer from the host: play forward, no "unknown" state.
    fixture.section_reports.set(false);
    assert!(!host.ui_track(&|| true).unwrap().items[0].takes[0].reversed);
}

/// Inventory content comparison: an unchanged host compares "same", any real change is
/// recognised. Regression (2026-11-22): REAPER's state counter advances on selection / zoom /
/// cursor moves, and treating it as a geometry change rearmed rendering on every click.
#[test]
fn inventory_content_gate_passes_only_real_changes() {
    let fixture = super::super::MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.inventory_enabled.set(true);
    let host = Arc::new(fixture.client());
    let first = host.ui_track(&|| true).unwrap();
    let second = host.ui_track(&|| true).unwrap();
    let mut published = std::collections::BTreeMap::new();
    published.insert(first.guid.clone(), first);
    let mut enumerated = std::collections::BTreeMap::new();
    enumerated.insert(second.guid.clone(), second);
    assert!(
        inventory_content_matches(&published, &enumerated),
        "宿主一字未改 ⇒ 两轮枚举逐字相同（target 指针与死字段的差异必须被排除）"
    );
    // Real change 1: a mute flip.
    fixture.set_value("B_MUTE", 1.);
    let muted = host.ui_track(&|| true).unwrap();
    let mut with_mute = std::collections::BTreeMap::new();
    with_mute.insert(muted.guid.clone(), muted);
    assert!(
        !inventory_content_matches(&published, &with_mute),
        "mute 翻转是真实变更，必须放行发布与失效路径"
    );
    // Real change 2: a take structure change (the comparator must cover the take array).
    let mut with_takes = std::collections::BTreeMap::new();
    let mut extra_take_track = published.values().next().unwrap().clone();
    let one_more = extra_take_track.items[0].takes[0].clone();
    extra_take_track.items[0].takes.push(one_more);
    with_takes.insert(extra_take_track.guid.clone(), extra_take_track);
    assert!(
        !inventory_content_matches(&published, &with_takes),
        "take 结构变化是真实变更"
    );
    // Real change 3: an item name change.
    let mut renamed = std::collections::BTreeMap::new();
    let mut renamed_track = published.values().next().unwrap().clone();
    renamed_track.items[0].name.push('!');
    renamed.insert(renamed_track.guid.clone(), renamed_track);
    assert!(
        !inventory_content_matches(&published, &renamed),
        "item 名称变化是真实变更"
    );
    // A different track set.
    let mut extra_track = published.clone();
    let another = host.ui_track(&|| true).unwrap();
    extra_track.insert(format!("{}-extra", another.guid), another);
    assert!(
        !inventory_content_matches(&published, &extra_track),
        "轨道集合变化是真实变更"
    );
}

fn midi_snapshot(pitches: &[f32], host_token: Option<&str>) -> Arc<MidiTakeSnapshot> {
    let notes = pitches
        .iter()
        .map(|pitch| hifishifter_kernel::midi_import::MidiNoteEvent {
            start_sec: 0.0,
            end_sec: 1.0,
            note: *pitch,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        })
        .collect();
    let mut data =
        hifishifter_kernel::midi_take::MidiTakeData::new_midi_take(notes, 4.0, "x".into());
    data.refresh_hash();
    Arc::new(MidiTakeSnapshot {
        host_token: host_token.map(str::to_owned),
        data,
        read_path: crate::host::reaper::MidiReadPath::EventTable,
    })
}

/// Regression: the inventory must see "only the MIDI content changed" (a note edit changes only
/// `MIDI_GetHash`; the old comparator ignored it).
#[test]
fn inventory_content_gate_sees_midi_changes() {
    let fixture = super::super::MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.inventory_enabled.set(true);
    let host = Arc::new(fixture.client());
    let first = host.ui_track(&|| true).unwrap();
    let mut published = std::collections::BTreeMap::new();
    published.insert(first.guid.clone(), first);

    // 1. A note changed: real change.
    let mut with_notes = published.clone();
    {
        let take = &mut with_notes.values_mut().next().unwrap().items[0].takes[0];
        take.midi_is_midi = true;
        take.midi = Some(midi_snapshot(&[60.0], Some("token-a")));
    }
    assert!(
        !inventory_content_matches(&published, &with_notes),
        "快照从无到有是真实变更"
    );

    // 2. Only the host token changed (e.g. text/sysex events): must pass too.
    let mut with_token = with_notes.clone();
    {
        let take = &mut with_token.values_mut().next().unwrap().items[0].takes[0];
        take.midi = Some(midi_snapshot(&[60.0], Some("token-b")));
    }
    assert!(
        !inventory_content_matches(&with_notes, &with_token),
        "宿主令牌变化也是真实变更（规范哈希覆盖不到的内容）"
    );

    // 3. Nothing changed: same (or every poll republishes).
    let mut same = with_notes.clone();
    {
        let take = &mut same.values_mut().next().unwrap().items[0].takes[0];
        take.midi = Some(midi_snapshot(&[60.0], Some("token-a")));
    }
    assert!(
        inventory_content_matches(&with_notes, &same),
        "逐字相同的两轮枚举不得被当成变更"
    );

    // 4. A degraded-state change is a real change.
    let mut degraded = published.clone();
    degraded.values_mut().next().unwrap().items[0].takes[0].degraded =
        Some("host field unreadable".into());
    assert!(
        !inventory_content_matches(&published, &degraded),
        "降级状态变化也是真实变更（界面要跟着从可编辑变成读取失败）"
    );
}

/// Regression: a negative `D_PLAYRATE` also means reverse and equals the direction bit; the plugin
/// used to `.abs()` the rate and silently rendered such takes forward.
#[test]
fn a_negative_play_rate_marks_the_take_as_reversed() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    // No direction bit: reverse is expressed only by the rate sign.
    fixture.section_reports.set(false);
    fixture.set_value("D_PLAYRATE", -1.0);
    let host = Arc::new(fixture.client());
    let take = &host.ui_track(&|| true).unwrap().items[0].takes[0];
    assert!(take.reversed, "负速率必须判为倒放");
    assert!(
        take.geometry.play_rate_signed < 0.0,
        "符号必须原样保留，写回时才能不被抹掉"
    );
    // The magnitude stays positive for direction-independent consumers.
    assert!((take.geometry.playback_rate - 1.0).abs() < 1e-9);
}

#[test]
fn a_positive_play_rate_without_a_section_stays_forward() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    fixture.section_reports.set(false);
    fixture.set_value("D_PLAYRATE", 2.0);
    let host = Arc::new(fixture.client());
    let take = &host.ui_track(&|| true).unwrap().items[0].takes[0];
    assert!(!take.reversed);
    assert!(take.geometry.play_rate_signed > 0.0);
}

/// The loop source (`B_LOOPSRC`) is an item property: read it into geometry and project it onto
/// the clip and every take (it enters the render cache key).
#[test]
fn loop_source_is_read_from_the_item_and_projected() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(2);
    fixture.enable_media();
    fixture.set_value("B_LOOPSRC", 1.);
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    assert!(
        track.items[0].geometry.loop_source,
        "B_LOOPSRC is an item attribute and must be read from the item"
    );

    let document = crate::render::document::DocumentSession::new(9877);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    document.present_host_inventory(&mut timeline, "ui-");
    let clip = &timeline.clips[0];
    assert!(
        clip.loop_enabled(),
        "loop must reach the flat clip projection"
    );
    assert!(
        clip.takes.iter().all(|take| take.loop_enabled),
        "loop is item-level, so every take of the item carries it"
    );
}

/// The inventory projection takes curvature from the axis the host actually uses; it runs after
/// `project_ui_fades_locked`, and reading the old `D_FADEINDIR` unconditionally would overwrite the
/// new-axis value (on 7.81 a new-axis 0.5 reads back as 0 on the old axis).
#[test]
fn inventory_projects_the_curvature_of_the_host_axis_in_use() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let geometry = track.items[0].geometry.clone();
    assert_ne!(
        geometry.fade_in_dir, geometry.fade_in_dir_new,
        "夹具必须让两套轴取值不同，否则这条测试对缺陷不敏感"
    );
    let document = crate::render::document::DocumentSession::new(9879);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    document.present_host_inventory(&mut timeline, "ui-");
    let clip = &timeline.clips[0];
    assert_eq!(clip.fade_in_dir, geometry.fade_in_dir_new);
    assert_eq!(clip.fade_out_dir, geometry.fade_out_dir_new);
}

/// Per-clip host media state keeps causes apart (they used to share one "waiting" line).
#[test]
fn host_media_state_separates_the_causes() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let document = crate::render::document::DocumentSession::new(9878);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);

    let mut payload = serde_json::json!({"clips": [
        {"id": format!("ui-ara-item-{item_id}"), "source_path": null, "reversed": false}
    ]});
    // Unclaimed and not a folder parent: in flight, not a fault.
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "pending");

    payload["clips"][0]["source_path"] = serde_json::json!("C:/pcm/source.wav");
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "ready");

    // Reverse is no longer a host media state: it waits for ARA audio like forward playback.
    payload["clips"][0]["source_path"] = serde_json::json!(null);
    payload["clips"][0]["reversed"] = serde_json::json!(true);
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "pending");
}

/// A claimed item has only one clip in a namespaced presentation. Regression "one item, two
/// clips": `claimed_id` compared un-namespaced `clip_ids` with the namespaced timeline, so every
/// round created a duplicate (earlier tests used the empty namespace, which hides it).
#[test]
fn a_claimed_item_presents_exactly_one_clip() {
    let fixture = claimed_host();
    let (document, item_id) = claimed_item(fixture, 9901);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    timeline
        .clips
        .push(editor_clip(&item_id, Some("ara://source")));
    document.present_host_inventory(&mut timeline, "ui-");
    let ids: Vec<&str> = timeline.clips.iter().map(|clip| clip.id.as_str()).collect();
    assert_eq!(ids, vec![format!("ui-ara-item-{item_id}").as_str()]);
    assert_eq!(
        timeline.clips[0].source_path().as_deref(),
        Some("ara://source"),
        "真 clip 的媒体身份不得被清单刷新剥掉"
    );
    assert_eq!(
        document
            .presentation_dupes
            .load(std::sync::atomic::Ordering::Acquire),
        0,
        "没有副本可收敛"
    );
    document.close();
}

/// The round where identity upgrades from `ara-region-{key}` to `ara-item-{guid}` still has one
/// clip (the old id-prefix filter would delete the real clip and keep a duplicate).
#[test]
fn a_pre_upgrade_region_clip_is_not_duplicated_after_the_upgrade() {
    let fixture = claimed_host();
    let (document, item_id) = claimed_item(fixture, 9902);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    // Round 1: key-shaped clip_ids and a region-shaped clip.
    document
        .clip_ids
        .lock_or_recover()
        .insert(7, "ara-region-7".into());
    let mut before = editor_clip(&item_id, Some("ara://source"));
    before.id = "ui-ara-region-7".into();
    timeline.clips.push(before);
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(timeline.clips.len(), 1, "升级前也只有一条");
    // Round 2: identity becomes the item GUID.
    document
        .clip_ids
        .lock_or_recover()
        .insert(7, format!("ara-item-{item_id}"));
    timeline.clips[0].id = format!("ui-ara-item-{item_id}");
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(
        timeline.clips.len(),
        1,
        "升级那一轮不得同时留下旧形态与副本：{:?}",
        timeline
            .clips
            .iter()
            .map(|clip| clip.id.clone())
            .collect::<Vec<_>>()
    );
    document.close();
}

/// An un-prefixed ARA clip is dropped in a namespaced presentation (the old `retain` kept every
/// id with an unrecognised prefix: the "immortal duplicate").
#[test]
fn a_stray_unprefixed_clip_is_dropped_from_a_namespaced_presentation() {
    let fixture = claimed_host();
    let (document, item_id) = claimed_item(fixture, 9903);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    timeline
        .clips
        .push(editor_clip(&item_id, Some("ara://source")));
    // Duplicate from the previous naming: same item, no prefix, no source.
    let mut stray = editor_clip(&item_id, None);
    stray.id = format!("ara-item-{item_id}");
    timeline.clips.push(stray);
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(
        timeline
            .clips
            .iter()
            .map(|clip| clip.id.clone())
            .collect::<Vec<_>>(),
        vec![format!("ui-ara-item-{item_id}")],
        "无前缀的残留必须被剔除"
    );
    document.close();
}

/// Repeated presentation rounds never accumulate a second clip.
#[test]
fn the_duplicate_never_outlives_one_refresh() {
    let fixture = claimed_host();
    let (document, item_id) = claimed_item(fixture, 9904);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    timeline
        .clips
        .push(editor_clip(&item_id, Some("ara://source")));
    for round in 0..5 {
        document.present_host_inventory(&mut timeline, "ui-");
        assert_eq!(
            timeline.clips.len(),
            1,
            "第 {round} 轮出现第二条 clip：{:?}",
            timeline
                .clips
                .iter()
                .map(|clip| clip.id.clone())
                .collect::<Vec<_>>()
        );
    }
    document.close();
}

/// GUI lookup returns the native id; with the caller's namespace added it must hit the editor
/// timeline (see `host_split.rs` and `clipboard.rs`), or split/paste receipts never confirm.
#[test]
fn the_gui_lookup_composes_into_the_presented_id() {
    let fixture = claimed_host();
    let (document, item_id) = claimed_item(fixture, 9905);
    let native = document
        .gui_clip_for_host_item(&item_id)
        .expect("已认领的 item 必须能被定位");
    let presented = format!("ui-{native}");
    assert_eq!(presented, format!("ui-ara-item-{item_id}"));
    document.close();
}

/// A minimal document with an ARA-claimed item and a live region. The `MockHost` is returned
/// because it owns the state the client points at (dropping it here would be a use-after-free).
fn claimed_item(
    fixture: &super::super::MockHost,
    id: u64,
) -> (Arc<crate::render::document::DocumentSession>, String) {
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let document = crate::render::document::DocumentSession::new(id);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, item_id.clone());
    document
        .clip_ids
        .lock_or_recover()
        .insert(7, format!("ara-item-{item_id}"));
    document
        .regions
        .lock_or_recover()
        .insert(7, Default::default());
    document
        .model_settled
        .store(true, std::sync::atomic::Ordering::Release);
    (document, item_id)
}

fn claimed_host() -> &'static super::super::MockHost {
    let fixture = super::super::MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.clear_markers();
    fixture.inventory_enabled.set(true);
    fixture
}

fn editor_clip(item_id: &str, source: Option<&str>) -> hifishifter_kernel::state::Clip {
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(serde_json::json!({
        "id": format!("ui-ara-item-{item_id}"),
        "track_id": "ui-host-track",
        "name": "real",
        "start_sec": 0.0,
        "length_sec": 1.0,
        "takes": [{"id": "t1", "source_path": source}],
    }))
    .unwrap();
    clip.normalize_takes();
    clip
}

/// "The host switched the active take" is provable (take GUID at authorisation vs. now), so it is
/// reported immediately instead of an `awaiting_region` timeout.
#[test]
fn a_switched_take_is_reported_immediately_and_stays_idempotent() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let document = crate::render::document::DocumentSession::new(9879);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);

    // Claimed by ARA, with the authorisation record pointing at another take GUID.
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, item_id.clone());
    document
        .authorized_takes
        .lock_or_recover()
        .insert(7, "{99999999-9999-9999-9999-999999999999}".into());

    let mut payload = serde_json::json!({"clips": [
        {"id": format!("ui-ara-item-{item_id}"), "source_path": null, "reversed": false}
    ]});
    // Reported in round one: unequal GUIDs, not elapsed time.
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "unavailable");
    assert_eq!(payload["clips"][0]["host_media_reason"], "take_switched");

    // Idempotent: the same reason again.
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "unavailable");
    assert_eq!(payload["clips"][0]["host_media_reason"], "take_switched");

    // After audio arrives: back to ready, timer cleared.
    payload["clips"][0]["source_path"] = serde_json::json!("C:/pcm/source.wav");
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "ready");
    assert!(document.pending_since.lock_or_recover().is_empty());
}

/// When ARA granted access but the read failed, the reason is `source_read_failed`, not
/// `awaiting_region`; it is recorded in `DocumentSession::source_failures`, apart from `ready`.
#[test]
fn an_authorized_but_unreadable_source_reports_its_real_reason() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let document = crate::render::document::DocumentSession::new(9882);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, item_id.clone());
    document.regions.lock_or_recover().insert(
        7,
        hifishifter_ara::mapping::AraPlaybackRegion {
            audio_source_persistent_id: "ara://source".into(),
            audio_modification_persistent_id: "mod".into(),
            ..Default::default()
        },
    );
    // Authorised but unreadable: report the real cause now.
    document
        .source_failures
        .lock_or_recover()
        .insert("ara://source".into(), "host read failed".into());

    let mut payload = serde_json::json!({"clips": [
        {"id": format!("ui-ara-item-{item_id}"), "source_path": null, "reversed": false}
    ]});
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "unavailable");
    assert_eq!(
        payload["clips"][0]["host_media_reason"],
        "source_read_failed"
    );

    // Once the read succeeds the entry vanishes.
    document.source_failures.lock_or_recover().clear();
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "pending");
}

/// Skipped playback regions must enter the payload (logging alone loses MIDI / zero-length items).
#[test]
fn skipped_regions_are_reported_in_the_payload() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let document = crate::render::document::DocumentSession::new(9883);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    document
        .skipped_regions
        .lock_or_recover()
        .push((2, "midi".into()));
    document
        .skipped_regions
        .lock_or_recover()
        .push((5, "zero_length".into()));

    let mut payload = serde_json::json!({"clips": []});
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["skipped_regions"]["count"], 2);
    assert_eq!(payload["skipped_regions"]["items"][0]["reason"], "midi");
    assert_eq!(payload["skipped_regions"]["items"][1]["index"], 5);

    document.skipped_regions.lock_or_recover().clear();
    let mut clean = serde_json::json!({"clips": []});
    document.decorate_host_media_locked(&mut clean, "ui-");
    assert!(clean.get("skipped_regions").is_none());
}

/// An unreadable direction bit (`PCM_Source_GetSectionInfo` unavailable) plays forward.
#[test]
fn an_unreadable_direction_is_assumed_forward() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    assert!(!track.items[0].takes[0].reversed);
    let document = crate::render::document::DocumentSession::new(9880);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);

    let mut payload = serde_json::json!({"clips": [
        {"id": format!("ui-ara-item-{item_id}"), "source_path": null, "reversed": false}
    ]});
    // Claimed, nothing pointing elsewhere: "still waiting".
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, item_id.clone());
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert!(payload["clips"][0]["reversed_known"].is_null());
    assert_eq!(payload["clips"][0]["host_media"], "pending");

    // B4: waiting longer never changes the verdict (the old `awaiting_region` was unprovable).
    {
        let mut since = document.pending_since.lock_or_recover();
        since.insert(
            item_id.clone(),
            std::time::Instant::now() - std::time::Duration::from_secs(10),
        );
    }
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(payload["clips"][0]["host_media"], "pending");
    assert!(payload["clips"][0].get("host_media_reason").is_none());
    assert_eq!(payload["clips"][0]["wait_seconds"].as_u64(), Some(10));
}

#[test]
fn host_take_set_projects_every_take_without_any_source_path() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(2);
    fixture.enable_media();
    fixture.section_reports.set(true);
    fixture.take_reversed.set(true);
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let document = crate::render::document::DocumentSession::new(9876);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(timeline.clips.len(), 1);
    let clip = &timeline.clips[0];
    assert_eq!(clip.takes.len(), 3);
    assert!(
        clip.takes.iter().all(|take| take.source_path.is_none()),
        "任何 take 都不得未经 ARA 授权带 source_path"
    );
    assert!(clip.takes.iter().all(|take| take.reversed));
    assert_eq!(clip.takes[0].playback_rate, 0.5);
    assert_eq!(clip.takes[0].channel_mode, 2);
    let active = clip.active_take_id.as_deref();
    assert!(active.is_some());
    assert!(clip
        .takes
        .iter()
        .any(|take| Some(take.id.as_str()) == active));
    assert_eq!(active, Some(clip.takes[0].id.as_str()));
    document.close();
}

/// The ARA-authorised take keeps its media through an inventory rebuild (rebuilt takes carry no
/// `source_path`, so it must be carried over or the clip shows the "waiting" placeholder).
#[test]
fn an_authorized_take_keeps_its_media_through_inventory_rebuild() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(2);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let active_take = track.items[0].geometry.take_id.clone();
    let document = crate::render::document::DocumentSession::new(9876);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    // ARA claimed the item and recorded the active take GUID.
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, item_id.clone());
    document
        .authorized_takes
        .lock_or_recover()
        .insert(7, active_take.clone());
    // The timeline has the clip (ARA identity + media) with ARA's own take naming.
    let mut timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"ui-host-track","name":"T","order":0}],
            "bpm":120.,"project_sec":1.,
            "clips":[{"id":format!("ui-ara-item-{item_id}"),"track_id":"ui-host-track",
                "name":"C","start_sec":0.,"length_sec":4.0/44100.,
                "takes":[{"id":"ara-clip-1-take-1","source_path":"authorized-source",
                    "source_start_sec":0.,"source_end_sec":4.0/44100.}]}],
        }))
        .unwrap();
    document.present_host_inventory(&mut timeline, "ui-");
    let clip = &timeline.clips[0];
    assert_eq!(clip.takes.len(), 3, "宿主清单的三个 take 都要出现");
    assert_eq!(
        clip.source_path().as_deref(),
        Some("authorized-source"),
        "授权媒体必须活过清单重建"
    );
    let granted = clip
        .takes
        .iter()
        .find(|take| take.id.ends_with(&active_take))
        .expect("授权 take 必须在清单里");
    assert_eq!(granted.source_path.as_deref(), Some("authorized-source"));
    assert!(
        clip.takes
            .iter()
            .filter(|take| take.id != granted.id)
            .all(|take| take.source_path.is_none()),
        "非授权 take 必须保持无源"
    );

    // The active take was switched (the record points at a vanished take): no take may carry the
    // old samples. An extra take forces the rebuild path.
    let stale = timeline.clips[0].clone();
    fixture.enable_takes(3);
    let grown = host.ui_track(&|| true).unwrap();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(grown.guid.clone(), grown);
    document
        .authorized_takes
        .lock_or_recover()
        .insert(7, "{99999999-9999-9999-9999-999999999999}".into());
    let mut again = hifishifter_kernel::state::TimelineState {
        clips: vec![stale],
        ..Default::default()
    };
    document.present_host_inventory(&mut again, "ui-");
    assert_eq!(again.clips[0].takes.len(), 4, "重建必须跟上宿主");
    assert!(
        again.clips[0].source_path().is_none(),
        "active take 换过之后不得沿用旧授权媒体"
    );
    assert!(again.clips[0]
        .takes
        .iter()
        .all(|take| take.source_path.is_none()));
    document.close();
}

/// T22: a missing authorisation record is not a revoked authorisation. After a reopen the single
/// writer (`remap_and_log`) often leaves the tables empty, and the old code stripped every clip's
/// source. "No record" means unknown: keep the media identity. A record that exists but does not
/// match (really switched take) still blocks.
#[test]
fn media_is_not_withheld_when_the_authorization_record_is_missing() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(2);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let document = crate::render::document::DocumentSession::new(9876);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    // Claimed by a live region, no authorisation record (reopened project).
    document
        .regions
        .lock_or_recover()
        .insert(7, hifishifter_ara::mapping::AraPlaybackRegion::default());
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, item_id.clone());
    assert!(document.authorized_takes.lock_or_recover().is_empty());

    let mut timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"ui-host-track","name":"T","order":0}],
            "bpm":120.,"project_sec":1.,
            "clips":[{"id":format!("ui-ara-item-{item_id}"),"track_id":"ui-host-track",
                "name":"C","start_sec":0.,"length_sec":4.0/44100.,
                "takes":[{"id":"ara-clip-1-take-1","source_path":"authorized-source",
                    "source_start_sec":0.,"source_end_sec":4.0/44100.}]}],
        }))
        .unwrap();
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(
        timeline.clips[0].source_path().as_deref(),
        Some("authorized-source"),
        "记录缺席只说明这一刻观察不到，不说明宿主撤销了授权：\
             把它当成撤销会一次性剥掉全部 clip 的源（重开工程后全屏'等待宿主音频'）"
    );

    // Contrast: a record pointing at another take still bars the old samples.
    document
        .authorized_takes
        .lock_or_recover()
        .insert(7, "{00000000-0000-0000-0000-000000000000}".into());
    let mut again = hifishifter_kernel::state::TimelineState {
        clips: vec![timeline.clips[0].clone()],
        ..Default::default()
    };
    document.present_host_inventory(&mut again, "ui-");
    assert!(
        again.clips[0].source_path().is_none(),
        "记录存在却对不上 = 宿主真的换了 take，必须继续拦"
    );
    document.close();
}

/// Switching the active take to another take of the same file keeps the authorised media: an equal
/// file path proves the same PCM (duplicating a take changes only the GUID); a different or
/// missing path still does not attach.
#[test]
fn a_take_switch_to_the_same_file_keeps_the_authorized_media() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(2);
    fixture.enable_media();
    *fixture.source_file_name.borrow_mut() = Some("C:/media/same.wav".into());
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let document = crate::render::document::DocumentSession::new(9881);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, item_id.clone());
    // No GUID matches (switched take) but the file path does.
    document
        .authorized_takes
        .lock_or_recover()
        .insert(7, "{99999999-9999-9999-9999-999999999999}".into());
    document
        .authorized_sources
        .lock_or_recover()
        .insert(7, "C:/media/same.wav".into());

    let mut timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"ui-host-track","name":"T","order":0}],
            "bpm":120.,"project_sec":1.,
            "clips":[{"id":format!("ui-ara-item-{item_id}"),"track_id":"ui-host-track",
                "name":"C","start_sec":0.,"length_sec":4.0/44100.,
                "takes":[{"id":"ara-clip-1-take-1","source_path":"authorized-source",
                    "source_start_sec":0.,"source_end_sec":4.0/44100.}]}],
        }))
        .unwrap();
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(
        timeline.clips[0].source_path().as_deref(),
        Some("authorized-source"),
        "同文件的 take 切换必须保住授权媒体（文件路径回退）"
    );

    // Path mismatch (another file): the old samples must not attach.
    document
        .authorized_sources
        .lock_or_recover()
        .insert(7, "C:/media/other.wav".into());
    let mut again = hifishifter_kernel::state::TimelineState {
        clips: vec![timeline.clips[0].clone()],
        ..Default::default()
    };
    document.present_host_inventory(&mut again, "ui-");
    assert!(
        again.clips[0]
            .takes
            .iter()
            .all(|take| take.source_path.is_none()),
        "文件不同时不得沿用旧授权媒体"
    );
    document.close();
}

/// After the host changes a take's channel mode the inventory rebuild must carry it to the clip
/// and the active take (the old early-return check ignored `channel_mode`, so the UI kept the
/// optimistic value). The test must run the inventory presentation again.
#[test]
fn a_channel_mode_change_survives_the_inventory_rebuild() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(1);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let document = crate::render::document::DocumentSession::new(9876);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    timeline.tracks.clear();
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(timeline.clips[0].channel_mode(), 2);

    fixture.set_value("I_CHANMODE", 3.);
    let refreshed = host.ui_track(&|| true).unwrap();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(refreshed.guid.clone(), refreshed);
    document.present_host_inventory(&mut timeline, "ui-");
    assert_eq!(
        timeline.clips[0].channel_mode(),
        3,
        "声道模式必须跟着宿主走，不能停在旧值"
    );
    assert!(
        timeline.clips[0]
            .takes
            .iter()
            .all(|take| take.channel_mode == 3),
        "每个 take 都要拿到新的声道模式"
    );
    document.close();
}

/// An item claimed by no region says "no region", not another item's fault (in the field two
/// items with out-of-range regions were reported as `unavailable/source_revoked`; the remedies
/// are opposite).
#[test]
fn an_unclaimed_item_reports_unclaimed() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).unwrap();
    let item_id = track.items[0].geometry.item_id.clone();
    let document = crate::render::document::DocumentSession::new(9881);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    // Deliberately no `region_items`: no region claims it this round.
    assert!(document.region_items_snapshot().is_empty());

    let mut payload = serde_json::json!({"clips": [
        {"id": format!("ui-ara-item-{item_id}"), "source_path": null}
    ]});
    document.decorate_host_media_locked(&mut payload, "ui-");
    assert_eq!(
        payload["clips"][0]["host_media"], "pending",
        "还在等就是还在等：不得升级成终态"
    );
    assert_eq!(
        payload["clips"][0]["host_media_reason"], "unclaimed",
        "原因码必须说「没有 region 认领」，而不是借用别人的源故障"
    );
    document.close();
}

/// I11: any track with a skipped item makes the whole round incomplete (consumers of `ui_scope`
/// only read this boolean).
#[test]
fn a_scope_with_an_omitted_item_is_incomplete() {
    let fixture = super::super::MockHost::new();
    fixture.enable_takes(0);
    fixture.enable_media();
    let host = Arc::new(fixture.client());
    let mut track = host.ui_track(&|| true).unwrap();
    assert_eq!(track.omitted_items, 0, "前提：完整枚举");
    let complete = UiScope::from_tracks(vec![track.clone()], None);
    assert!(complete.complete);
    assert!(complete.reason.is_none());

    track.omitted_items = 2;
    let incomplete = UiScope::from_tracks(vec![track], None);
    assert!(!incomplete.complete, "有被跳过的 item ⇒ 整轮不可用");
    assert!(
        incomplete
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains('2')),
        "原因里必须带上数量：{:?}",
        incomplete.reason
    );
}

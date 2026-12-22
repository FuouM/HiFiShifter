use super::*;
use hifishifter_plugin_core::sync;

#[test]
fn item_source_snapshot_does_not_hold_items_while_waiting_for_regions() {
    let document = DocumentSession::new(900001);
    let regions = document.regions.lock_or_recover();
    let (tx, rx) = std::sync::mpsc::channel();
    let concurrent = document.clone();
    let reader = std::thread::spawn(move || {
        tx.send(()).unwrap();
        concurrent.item_source_pairs()
    });
    rx.recv().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
    let mut inversion = false;
    while std::time::Instant::now() < deadline {
        if document.region_items.try_lock().is_err() {
            inversion = true;
            break;
        }
        std::thread::yield_now();
    }
    drop(regions);
    reader.join().unwrap();
    assert!(
        !inversion,
        "item mapping was acquired before the regions snapshot"
    );
    document.close();
}

/// **B4: however long the wait, it stays "pending" and never escalates to a terminal cause.**
/// The wait time is emitted as `wait_seconds`; uses the pass every host runs.
#[test]
fn a_clip_that_waits_forever_still_says_it_is_waiting() {
    let document = DocumentSession::new(40_002);
    let mut payload = serde_json::json!({
        "clips": [{"id": "ara-region-12", "track_id": "t",
                   "start_sec": 0.0, "length_sec": 1.0}],
    });
    // Start was 60 s ago: the old code would turn terminal this round.
    document.pending_since.lock_or_recover().insert(
        "ara-region-12".to_owned(),
        std::time::Instant::now() - std::time::Duration::from_secs(60),
    );
    document.decorate_host_media_locked(&mut payload, "");
    let clip = &payload["clips"][0];
    assert_eq!(clip["host_media"], "pending");
    assert!(
        clip.get("host_media_reason").is_none(),
        "等待不得附带原因码：原因码在界面上是一句断言"
    );
    assert_eq!(
        clip["wait_seconds"].as_u64(),
        Some(60),
        "等了多久必须作为读数发出，等待才有上界可言"
    );
}

/// **Invariant: one host item presents exactly one clip, also during the identity upgrade
/// window.** After a move/split/slip the timeline could hold both `ara-region-{key}` and
/// `ara-item-{guid}` for the same item ("old and new clip both kept").
#[test]
fn a_host_item_presents_exactly_one_clip_during_the_identity_upgrade() {
    let document = DocumentSession::new(40_003);
    let key = 0x1234_u64;
    let clip_id = format!("ara-region-{key}");
    document
        .clip_ids
        .lock_or_recover()
        .insert(key, clip_id.clone());
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"t","order":0}],
        "clips":[{"id":clip_id,"name":"A","track_id":"track",
                  "start_sec":0.0,"length_sec":1.0,
                  "takes":[{"id":"t1","source_start_sec":0.0,"source_end_sec":1.0}]}],
        "bpm":120,"project_sec":1.0
    }))
    .unwrap();
    // Host inventory: one item whose geometry equals the mapped one exactly.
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
    item.geometry.item_id = "{ITEM-1}".into();
    track.items = vec![item];
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    document.present_host_inventory(&mut timeline, "");
    assert_eq!(
        timeline.clips.len(),
        1,
        "同一个宿主 item 不得被画成两条 clip（升级窗口内也不行）"
    );
    // Idempotent: another round must not add a clip.
    document.present_host_inventory(&mut timeline, "");
    assert_eq!(timeline.clips.len(), 1, "重复呈现必须是幂等的");
}

/// **Invariant: a leftover region-shaped clip must be removed, not coexist with the item clip.**
/// Clips now have one producer (`hifishifter_kernel::editor::assembly`), `ara-item-{guid}` is the
/// only shape, so a region-shaped clip is a leftover (it would be undraggable: write-back reports
/// `no unique directly bound host take`).
#[test]
fn a_region_shaped_relic_is_dropped_when_the_host_exposes_items() {
    let document = DocumentSession::new(40_004);
    let key = 0x5678_u64;
    let region_id = format!("ara-region-{key}");
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let item_id = track.items[0].geometry.item_id.clone();
    let item_clip_id = format!("ara-item-{item_id}");
    document
        .clip_ids
        .lock_or_recover()
        .insert(key, region_id.clone());
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(key, item_id.clone());
    document
        .regions
        .lock_or_recover()
        .insert(key, hifishifter_ara::mapping::AraPlaybackRegion::default());
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"t","order":0}],
            "clips":[
                {"id":region_id,"name":"A","track_id":"track","start_sec":0.0,"length_sec":1.0,
                 "source_path":"/pcm.wav",
                 "takes":[{"id":"t1","source_path":"/pcm.wav","source_start_sec":0.0,"source_end_sec":1.0}]}
            ],
            "bpm":120,"project_sec":1.0
        }))
        .unwrap();
    document.present_host_inventory(&mut timeline, "");
    let ids: Vec<&str> = timeline.clips.iter().map(|clip| clip.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![item_clip_id.as_str()],
        "残留的 region 形态 clip 必须被剔除，只留下 item 形态的那一条"
    );
}

/// **Invariant: within one presentation round a model track belongs to at most one host track.**
/// After the user drags an item to another track, ARA's region may still report the old
/// sequence, so two host tracks would write into one model track (names overwritten, "two tracks
/// folded into one"). Contract: the host inventory is the authority for **tracks**; a host track
/// that cannot claim an **exclusive** model track falls back to its own host identity and its
/// clips follow it.
#[test]
fn two_host_tracks_must_not_collapse_into_one_model_track() {
    let document = DocumentSession::new(41_001);
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let base = api.ui_track(&|| true).unwrap();

    let item_a = base.items[0].geometry.item_id.clone();
    let mut item_b = base.items[0].clone();
    item_b.geometry.item_id = "{BBBBBBBB-0000-0000-0000-000000000002}".into();

    let mut track_a = base.clone();
    track_a.guid = "{AAAAAAAA-0000-0000-0000-000000000001}".into();
    track_a.id = "ara-sequence-a".into();
    track_a.name = "轨道 1".into();
    track_a.items = vec![base.items[0].clone()];
    let mut track_b = base.clone();
    track_b.guid = "{BBBBBBBB-0000-0000-0000-000000000002}".into();
    // Never learned an ARA identity: the normal state of a new/empty track.
    track_b.id = "host-track-{BBBBBBBB-0000-0000-0000-000000000002}".into();
    track_b.name = "轨道 2".into();
    track_b.items = vec![item_b.clone()];
    {
        let mut guard = document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks);
        let tracks = Arc::make_mut(&mut *guard);
        tracks.insert(track_a.guid.clone(), track_a);
        tracks.insert(track_b.guid.clone(), track_b);
    }
    // ARA side lags: both items' regions still report the **first** sequence.
    document
        .clip_ids
        .lock_or_recover()
        .insert(11, format!("ara-item-{item_a}"));
    document
        .clip_ids
        .lock_or_recover()
        .insert(22, format!("ara-item-{}", item_b.geometry.item_id));
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(11, item_a.clone());
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(22, item_b.geometry.item_id.clone());

    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"ara-sequence-a","name":"轨道 1","order":0}],
            "clips":[
                {"id":format!("ara-item-{item_a}"),"name":"A","track_id":"ara-sequence-a",
                 "start_sec":0.0,"length_sec":1.0,
                 "takes":[{"id":"t-a","source_path":"/a.wav","source_start_sec":0.0,"source_end_sec":1.0}]},
                {"id":format!("ara-item-{}", item_b.geometry.item_id),"name":"B",
                 "track_id":"ara-sequence-a","start_sec":2.0,"length_sec":1.0,
                 "takes":[{"id":"t-b","source_path":"/b.wav","source_start_sec":0.0,"source_end_sec":1.0}]}
            ],
            "bpm":120,"project_sec":3.0
        }))
        .unwrap();

    document.present_host_inventory(&mut timeline, "");

    assert_eq!(
        timeline.tracks.len(),
        2,
        "两条宿主轨必须还是两条：{:?}",
        timeline
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>()
    );
    let second = timeline
        .clips
        .iter()
        .find(|clip| clip.id == format!("ara-item-{}", item_b.geometry.item_id))
        .map(|clip| clip.track_id.clone())
        .expect("第二条 clip 必须还在");
    assert_ne!(
        second, "ara-sequence-a",
        "拖到第二条轨的 item 不得留在第一条轨上"
    );
    assert!(
        timeline.tracks.iter().any(|track| track.id == second),
        "它落到的轨道必须真的被呈现出来"
    );
    // The first track's properties must not be overwritten by the second.
    let first = timeline
        .tracks
        .iter()
        .find(|track| track.id == "ara-sequence-a")
        .unwrap();
    assert_eq!(first.name, "轨道 1", "轨道 1 的名字被轨道 2 覆盖了");
}

/// A track leaving the host inventory is removed only **once**, not remembered as a host track
/// forever. Regression: `ui_known_tracks` only unioned, so a track that left a folder was pruned
/// every round even with ARA clips.
#[test]
fn a_track_leaving_the_host_inventory_is_dropped_once_not_forever() {
    let model = ModelHandle::new();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let base = api.ui_track(&|| true).unwrap();

    let mut staying = base.clone();
    staying.id = "host-staying".into();
    staying.guid = "{66666666-6666-6666-6666-666666666666}".into();
    staying.items.clear();
    let mut leaving = base.clone();
    leaving.id = "host-leaving".into();
    leaving.guid = "{77777777-7777-7777-7777-777777777777}".into();
    leaving.items.clear();

    let mut timeline = TimelineState::default();
    timeline.tracks.clear();
    {
        let mut guard = document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks);
        let tracks = Arc::make_mut(&mut *guard);
        tracks.insert(staying.guid.clone(), staying.clone());
        tracks.insert(leaving.guid.clone(), leaving.clone());
    }
    document.present_host_inventory(&mut timeline, "");
    assert!(timeline
        .tracks
        .iter()
        .any(|track| track.id == "host-staying"));
    assert!(timeline
        .tracks
        .iter()
        .any(|track| track.id == "host-leaving"));

    // One track leaves the inventory (e.g. dragged out of a folder), another stays.
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .remove(&leaving.guid);
    document.present_host_inventory(&mut timeline, "");
    assert!(
        !timeline
            .tracks
            .iter()
            .any(|track| track.id == "host-leaving"),
        "离开清单的轨道必须被剔除一次"
    );
    assert!(
        !document
            .ui_known_tracks
            .lock_or_recover()
            .contains("host-leaving"),
        "剔除之后不得永久残留，否则此后每一轮都会被误剔"
    );

    // Key regression: afterwards it must stay when it appears as an ordinary ARA track.
    let mut timeline = TimelineState::default();
    timeline.tracks = vec![serde_json::from_value(
        serde_json::json!({"id":"host-leaving","name":"now an ARA track","order":0}),
    )
    .unwrap()];
    document.present_host_inventory(&mut timeline, "");
    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track.id == "host-leaving"),
        "不再属于宿主清单的轨道要按普通 ARA 轨道保留"
    );
    document.close();
}

/// **Inventory lag does not delete; inventory absence does.** `orphan_within_grace` asks "was it
/// **seen**": never seen => keep (the host just split, enumeration throttled); seen and gone this
/// round => remove at once (no ghost clips); inventory incomplete this round => keep. A clip's
/// existence is decided by the host item (the assembler's only input), not by regions.
#[test]
fn a_clip_whose_item_leaves_the_inventory_is_dropped() {
    let model = ModelHandle::new();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "host-only-track".into();
    let item_id = track.items[0].geometry.item_id.clone();
    let clip_id = format!("ara-item-{item_id}");
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);

    // Round one: the item is in the inventory => the clip appears and is marked "seen".
    let mut timeline = TimelineState::default();
    document.present_host_inventory(&mut timeline, "");
    assert!(
        timeline.clips.iter().any(|clip| clip.id == clip_id),
        "清单里有这个 item 时它必须被呈现"
    );

    // Round two: the host no longer reports it => already "seen", remove at once.
    for track in Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .values_mut()
    {
        track.items.clear();
    }
    document.present_host_inventory(&mut timeline, "");
    assert!(
        timeline.clips.is_empty(),
        "清单不再报告这个 item 时，clip 必须被剔除"
    );
    document.close();
}

/// "In flight" must exclude **terminal** states, or the app state stays "in progress" forever.
/// Folder parent / read failure / timeout without claim never become ready; only clips that
/// started waiting and have not timed out count.
#[test]
fn media_in_flight_items_excludes_terminal_states() {
    use std::time::{Duration, Instant};
    let model = ModelHandle::new();
    let document = model.session();
    let clip = |id: &str, source: Option<&str>| {
        let mut clip =
                serde_json::from_value::<hifishifter_kernel::state::Clip>(serde_json::json!({
                    "id": id, "track_id":"t", "name":"c", "start_sec":0., "length_sec":0.5,
                    "takes":[{"id":"tk","source_path":source,"source_start_sec":0.,"source_end_sec":0.5}]
                }))
                .unwrap();
        // Flat fields come from the active take; materialise so "has a source" is testable.
        clip.normalize_takes();
        clip
    };
    let timeline = TimelineState {
        clips: vec![clip("ara-item-{G}", None)],
        ..Default::default()
    };
    // No `pending_since` entry => treated as just entered flight.
    assert_eq!(document.media_in_flight_items(&timeline), 1);

    // Timed out => terminal (`unavailable`), no longer counted.
    document.pending_since.lock_or_recover().insert(
        "{G}".into(),
        Instant::now() - PENDING_MEDIA_TIMEOUT - Duration::from_secs(1),
    );
    assert_eq!(document.media_in_flight_items(&timeline), 0);

    // Source read failed => terminal, not counted even before the timeout.
    document.pending_since.lock_or_recover().clear();
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, "{G}".into());
    document.regions.lock_or_recover().insert(
        7,
        hifishifter_ara::mapping::AraPlaybackRegion {
            audio_source_persistent_id: "ara://source".into(),
            ..Default::default()
        },
    );
    document
        .source_failures
        .lock_or_recover()
        .insert("ara://source".into(), "boom".into());
    assert_eq!(document.media_in_flight_items(&timeline), 0);

    // Has a source => not counted; muted clips are not counted either.
    document.source_failures.lock_or_recover().clear();
    let ready = TimelineState {
        clips: vec![clip("ara-item-{G}", Some("ara://source"))],
        ..Default::default()
    };
    assert_eq!(document.media_in_flight_items(&ready), 0);
    let mut muted = clip("ara-item-{G}", None);
    muted.muted = true;
    assert_eq!(
        document.media_in_flight_items(&TimelineState {
            clips: vec![muted],
            ..Default::default()
        }),
        0
    );
    document.close();
}

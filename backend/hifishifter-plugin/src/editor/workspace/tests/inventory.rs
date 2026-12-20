use super::*;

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

/// **B4：等得再久也仍然是"在等"，不会升级成一句断言了原因的话。**
///
/// 【为什么这条取代了 T14 的两个用例】T14 修的是"曾经有过源的不该走进超时"，
/// 而超时本身才是病根：它把"我们这一轮没观察到"说成"宿主不会交付了"。那句断言
/// 在界面上就是"等待宿主提供音频"，于是只要展示侧的身份链断一次，**每一个** clip
/// 都会被盖上同一句话 —— 用户报的"无论什么情况全部 Clip 都在等"正是它。
///
/// 现在等待没有终态：状态恒为 `pending`，等待时长作为读数（`wait_seconds`）发出。
/// 走的是**任何宿主都会跑**的那一趟（不需要原生扩展）。
#[test]
fn a_clip_that_waits_forever_still_says_it_is_waiting() {
    let document = DocumentSession::new(40_002);
    let mut payload = serde_json::json!({
        "clips": [{"id": "ara-region-12", "track_id": "t",
                   "start_sec": 0.0, "length_sec": 1.0}],
    });
    // 起点早在 60 s 之前：旧实现会在这一轮判成终态。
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

/// **不变量：一个宿主 item 只呈现一条 clip —— 身份升级窗口内也一样。**
///
/// 【为什么这条是回归】宿主里移动 / 分割 / Slip 之后，时间轴上会同时出现
/// `ara-region-{key}`（映射层按 region key 派生）与 `ara-item-{guid}`（清单侧
/// 为"还没被认领的 item"造的占位）两条 clip。它们指向**同一个宿主 item**，
/// 用户看到的就是"编辑前的旧 Clip 与编辑后的新 Clip 都保留在时间轴上"。
///
/// 修法有两条腿：占位**复用同一段时间上那条未升级的 clip**（本用例钉的这条），
/// 以及折叠按宿主实体而不是 id 字符串（下一条用例钉的那条）。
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
    // 宿主清单：一条 item，几何与映射出来的那条完全一致。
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
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    document.present_host_inventory(&mut timeline, "");
    assert_eq!(
        timeline.clips.len(),
        1,
        "同一个宿主 item 不得被画成两条 clip（升级窗口内也不行）"
    );
    // 幂等：再跑一轮不许多出一条。
    document.present_host_inventory(&mut timeline, "");
    assert_eq!(timeline.clips.len(), 1, "重复呈现必须是幂等的");
}

/// **不变量：region 形态的残留 clip 必须被剔除，不能与 item clip 并存。**
///
/// 【契约反过来了，而且这次是对的】旧实现在这里做"折叠"：把
/// `ara-region-{key}` 与 `ara-item-{guid}` 认成同一个实体的两个名字，留下有源的
/// 那一条。那层逻辑存在的**唯一理由**是 clip 有**两个生产者**（映射层按 region 造、
/// 清单层按 item 造）。
///
/// 现在只有一个生产者（`hifishifter_kernel::editor::assembly`），
/// `ara-item-{guid}` 是唯一形态。一条 region 形态的 clip 只可能是上一轮的残留 ——
/// 留着它就是"同一个 item 两条 clip"（用户报的"多出来的片段"，而且其中一条
/// 拖不动：写回报 `no unique directly bound host take`）。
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
            .lock_or_recover_ranked(crate::sync::LockRank::RegionItems),
    )
    .insert(key, item_id.clone());
    document
        .regions
        .lock_or_recover()
        .insert(key, hifishifter_ara::mapping::AraPlaybackRegion::default());
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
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

/// **不变量：一轮呈现里，一条模型轨最多属于一条宿主轨。**
///
/// 【现场】两条宿主轨各挂一个实例：轨道 1 有 3 个 item、轨道 2 为空。用户把第 3 个
/// item 从轨道 1 拖到轨道 2 之后，REAPER 的 ARA 侧不一定立刻跟随 —— 这条 item 的
/// region 仍报**旧序列**，于是它的 clip 仍挂在旧轨的模型 id 上。旧实现把「clip 的
/// 模型轨」当唯一权威：轨道 2 的 item 解析出轨道 1 的 id ⇒ 两条宿主轨写进同一条模型
/// 轨 ⇒ 用户看到的正是「两条轨折成一条、三条 clip 全在它上面」，而且轨道 1 的名字被
/// 轨道 2 覆盖（那段 write-back 只是在改同一条轨）。
///
/// 【契约】宿主清单是**轨道的**权威：一条宿主轨在这份呈现里必须有自己的一行。它认领
/// 不到**独占**的模型轨时退回自己的宿主身份，并且它名下的 clip 跟着它走 —— 否则
/// 用户拖过去的 item 会留在原轨上，比「多一行空轨」更难解释。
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
    // 从未学到过 ARA 身份 —— 这正是「新建 / 空轨」的常态。
    track_b.id = "host-track-{BBBBBBBB-0000-0000-0000-000000000002}".into();
    track_b.name = "轨道 2".into();
    track_b.items = vec![item_b.clone()];
    {
        let mut guard = document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks);
        let tracks = Arc::make_mut(&mut *guard);
        tracks.insert(track_a.guid.clone(), track_a);
        tracks.insert(track_b.guid.clone(), track_b);
    }
    // ARA 侧滞后：两条 item 的 region 都仍报**第一条**序列。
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
            .lock_or_recover_ranked(crate::sync::LockRank::RegionItems),
    )
    .insert(11, item_a.clone());
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(crate::sync::LockRank::RegionItems),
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
    // 第一条轨的属性不能被第二条轨覆盖（旧实现里两轮写的是同一行）。
    let first = timeline
        .tracks
        .iter()
        .find(|track| track.id == "ara-sequence-a")
        .unwrap();
    assert_eq!(first.name, "轨道 1", "轨道 1 的名字被轨道 2 覆盖了");
}

/// 离开宿主清单的轨道只该被剔除**一次**，不能被永久记成"宿主轨道"。
///
/// 【回归】`ui_known_tracks` 旧实现只做并集：一条曾进过清单、后来离开 folder 的
/// 轨道会被永久记住，于是每一轮呈现都把它从时间线上剔掉 —— 哪怕它仍有 ARA clip、
/// 本该作为普通 ARA 轨道显示。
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
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks);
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

    // 一条轨道离开清单（例如被拖出 folder），另一条还在 —— 清单非空，本轮照常呈现。
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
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

    // 关键回归：此后它以普通 ARA 轨道身份出现时必须留得住。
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

/// **清单滞后不删、清单缺席才删。**
///
/// 【契约】\`orphan_within_grace\` 的判据是"**见过**没有"：
///
/// * 从没见过 ⇒ 保留（宿主刚分割、枚举被节流，不能当删除证据）；
/// * 见过、这一轮没了 ⇒ 立即撤下（否则就是"宿主里没有、插件里还在"的幽灵）；
/// * 清单本轮不完整 ⇒ 一律保留（枚举失败不能当删除证据）。
///
/// 【为什么存活判据不再看 region】clip 的存在由宿主 item 决定（装配器的唯一输入）。
/// region 是"这段播放素材的哪一段"，它销毁不销毁都不能让一条已经没有 item 支撑的
/// clip 继续留在画布上。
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
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);

    // 第一轮：item 在清单里 ⇒ clip 出现，并被记为"见过"。
    let mut timeline = TimelineState::default();
    document.present_host_inventory(&mut timeline, "");
    assert!(
        timeline.clips.iter().any(|clip| clip.id == clip_id),
        "清单里有这个 item 时它必须被呈现"
    );

    // 第二轮：宿主不再报告它 ⇒ 已经"见过"，立即撤下。
    for track in Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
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

/// "在途"必须排除**终态**，否则应用状态会永久停在"进行中"。
///
/// 【为什么这条是回归测试】此前 `EditorSession::state` 的 `inventory_pending` 直接数
/// "缺 `source_path` 的片段"。folder 父轨 / 样本读取失败 / 超期未认领都是终态，永远
/// 不会再变成 ready ⇒ 状态片永远转圈。现在只有"已开始等待且未超期"的才计入。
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
        // 扁平字段来自 active take；不物化就测不到"有源"这一档。
        clip.normalize_takes();
        clip
    };
    let timeline = TimelineState {
        clips: vec![clip("ara-item-{G}", None)],
        ..Default::default()
    };
    // 无 `pending_since` 记录 ⇒ 视为刚进入在途。
    assert_eq!(document.media_in_flight_items(&timeline), 1);

    // 超期 ⇒ 终态（`unavailable`），不再计入。
    document.pending_since.lock_or_recover().insert(
        "{G}".into(),
        Instant::now() - PENDING_MEDIA_TIMEOUT - Duration::from_secs(1),
    );
    assert_eq!(document.media_in_flight_items(&timeline), 0);

    // 源读取失败 ⇒ 终态，即便还没超期也不计入。
    document.pending_since.lock_or_recover().clear();
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(crate::sync::LockRank::RegionItems),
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

    // 有源 ⇒ 不计入；静音片段也不计入。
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

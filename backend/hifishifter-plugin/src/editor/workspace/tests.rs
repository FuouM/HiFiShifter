use super::*;
use crate::ara::model::ModelHandle;
use crate::render::extension::ExtensionOwner;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::ExtensionRoles;
use std::sync::Arc;

/// **回归：载荷里前端读的那一栏（`clip_gain`）必须由宿主投影写出来。**
///
/// 【现场】ARA 里拖 Clip 增益旋钮 / 右键"规格化"：REAPER 的 item 收到了增益，
/// 插件时间线上的 Clip 却回弹，日志里是 `set_clips_state_bulk` 的
/// "clip was edited in the host but its ARA geometry has not caught up"。
/// 根因不是宿主慢，而是**字段选错了**：`display_item_gain` 只写 `gain`
/// （`skip_serializing`，序列化时根本不出门），载荷里的 `clip_gain` 于是永远是
/// 旧值 —— 前端按它整份回灌（旋钮 + 波形峰值回弹），完成门也拿它当判据
/// （写入成功被判失败）。
#[test]
fn the_item_gain_the_ui_reads_is_projected_into_the_payload() {
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut geometry = api.ui_track(&|| true).unwrap().items[0].geometry.clone();
    geometry.item_gain = 1.7;
    let mut payload = serde_json::json!({
        "clip_gain": 1.0,
        "gain": 1.0,
        "takes": [{"id": "t1", "gain": 1.0}],
    });
    decorate_item_gain(&mut payload, &geometry);
    assert_eq!(
        payload["clip_gain"],
        serde_json::json!(1.7),
        "前端读的是 clip_gain；漏写它等于让旋钮与波形峰值回弹"
    );
    assert_eq!(
        payload["gain"],
        serde_json::json!(geometry.take_gain),
        "载荷的 gain 是 take 层：写 item 增益会让回执拿它当 take 层期望值报分歧"
    );
    assert_eq!(payload["host_gain"]["item"], serde_json::json!(1.7));
    assert_eq!(
        payload["host_gain"]["take"],
        serde_json::json!(geometry.take_gain),
        "真实 take 音量必须原样保留，不能被 item 增益覆盖"
    );
}

/// **回归：两层增益在载荷里各占各的栏，谁也不许顶替谁。**
///
/// 【现场】REAPER ARA 里把 Clip 增益 +12 dB 再归零，日志里恰好两条互为镜像的行：
/// `gain=4.0 expected 1.0` / `gain=1.0 expected 4.0`。两次写入都没有失败 ——
/// 是**投影**把 item 增益写进了 take 层（`clip["gain"]` 与每一条 `takes[].gain`），
/// 于是"载荷里的 take 音量"永远是 item 音量的副本。
#[test]
fn the_payload_keeps_the_take_layer_separate_from_the_item_layer() {
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut geometry = api.ui_track(&|| true).unwrap().items[0].geometry.clone();
    geometry.item_gain = 4.0;
    geometry.take_gain = 0.5;
    // take id 在载荷里带命名空间前缀，投影按后缀认领（见 `decorate_item_gain`）。
    let namespaced = format!("hfs-test-take-{}", geometry.take_id);
    let mut payload = serde_json::json!({
        "clip_gain": 1.0,
        "gain": 1.0,
        "takes": [
            {"id": namespaced, "gain": 1.0},
            {"id": "hfs-test-take-sibling", "gain": 0.25},
        ],
    });
    decorate_item_gain(&mut payload, &geometry);
    assert_eq!(
        payload["clip_gain"],
        serde_json::json!(4.0),
        "item 层只写 clip_gain"
    );
    assert_eq!(
        payload["gain"],
        serde_json::json!(0.5),
        "take 层取 g.take_gain，不许拿 item 增益顶上"
    );
    assert_eq!(
        payload["takes"][0]["gain"],
        serde_json::json!(0.5),
        "几何描述的那条 take 必须投影它自己的 D_VOL"
    );
    assert_eq!(
        payload["takes"][1]["gain"],
        serde_json::json!(0.25),
        "别的 take 有自己的音量，不许被同一条几何覆盖"
    );
}

/// **回归：认不到 take 时不写 take 层，而不是拿 item 增益顶上。**
#[test]
fn a_take_the_geometry_does_not_describe_keeps_its_own_gain() {
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut geometry = api.ui_track(&|| true).unwrap().items[0].geometry.clone();
    geometry.item_gain = 2.0;
    geometry.take_gain = 0.5;
    let mut payload = serde_json::json!({
        "clip_gain": 1.0,
        "gain": 1.0,
        "takes": [{"id": "someone-elses-take", "gain": 0.25}],
    });
    decorate_item_gain(&mut payload, &geometry);
    assert_eq!(payload["takes"][0]["gain"], serde_json::json!(0.25));
}

/// **回归：item 增益只写 item 层，绝不写 take 投影。**
#[test]
fn item_gain_writes_only_the_item_layer() {
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(serde_json::json!({
        "id": "c1",
        "track_id": "t1",
        "name": "c",
        "start_sec": 0.0,
        "length_sec": 1.0,
        "clip_gain": 1.0,
        "gain": 1.0,
        "takes": [{"id": "k1", "gain": 0.5}],
    }))
    .unwrap();
    clip.normalize_takes();
    crate::host::facts::write_item_gain(&mut clip, 1.7);
    assert!((clip.clip_gain - 1.7).abs() < 1e-6);
    assert!(
        (clip.gain - 0.5).abs() < 1e-6,
        "clip.gain 是 take 投影，不能被 item 增益覆盖"
    );
    assert!((clip.takes[0].gain - 0.5).abs() < 1e-6);
}

/// **回归：宿主 take 音量穿过一次 normalize 仍存活。**
#[test]
fn a_host_take_volume_survives_a_normalize_roundtrip() {
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(serde_json::json!({
        "id": "c1",
        "track_id": "t1",
        "name": "c",
        "start_sec": 0.0,
        "length_sec": 1.0,
        "clip_gain": 2.0,
        "gain": 1.0,
        "takes": [{"id": "k1", "gain": 0.5}],
    }))
    .unwrap();
    clip.normalize_takes();
    assert!((clip.takes[0].gain - 0.5).abs() < 1e-6);
    assert!((clip.clip_gain - 2.0).abs() < 1e-6);
}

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

/// **MIDI 片段的媒体状态是 `midi_ready`，不是 `ready`。**
///
/// 【为什么这条是回归】两条都"就绪"，但在"要不要取 PCM"上结论**相反**：
/// `ready` 的读者会去要一份波形，而 MIDI item 在宿主里没有可授权的音频源。
/// 现场（REAPER 7.8.5，2026-12-01 01:40:39）`media ready=8` 里 7 条是 MIDI，
/// 日志读起来像"8 条 clip 都有音频"，而实际上只有 1 条有。
#[test]
fn midi_clips_report_midi_ready_not_audio_ready() {
    let document = DocumentSession::new(40_003);
    let mut payload = serde_json::json!({
        "clips": [
            {"id": "ara-region-7", "track_id": "t", "start_sec": 0.0, "length_sec": 1.0,
             "midi_role": "midi_take"},
            {"id": "ara-region-8", "track_id": "t", "start_sec": 1.0, "length_sec": 1.0,
             "source_path": "C:/a.wav"},
        ],
    });
    document.decorate_host_media_locked(&mut payload, "");
    assert_eq!(
        payload["clips"][0]["host_media"], "midi_ready",
        "MIDI 内容没有音频通路；报 ready 会让调用方去要一份不存在的 PCM"
    );
    assert_eq!(payload["clips"][1]["host_media"], "ready");
    // 等待计时与原因码都不该出现在 MIDI 片段上。
    assert!(payload["clips"][0].get("host_media_reason").is_none());
    assert!(payload["clips"][0].get("wait_seconds").is_none());
    document.close();
}

/// **MIDI item 没有 ARA region，但它必须照常出现在工作区里。**
///
/// 【为什么这条是回归】MIDI item 的 clip 只能带宿主清单给的轨道 id
/// （`host-track-{guid}`），而工作区时间线的轨道行来自 region 侧
/// （`ara-sequence-*`）。旧实现在父链求解里用 `ok_or("workspace track identity
/// missing")?` 直接失败 ⇒ **一个 MIDI item 就能让整份工作区时间线打不开**，
/// 用户看到的是报错 + 所有 Clip 停在占位。
#[test]
fn a_midi_item_without_any_region_does_not_break_the_workspace_timeline() {
    let document = DocumentSession::new(40_004);
    *document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(
        serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"host-track-{midi}","name":"MIDI","order":0}],
            "clips":[{
                "id":"ara-item-{midi}", "track_id":"host-track-{midi}", "name":"MIDI",
                "start_sec":0.0, "length_sec":2.0,
                "takes":[{"id":"t","midi_take":{"role":"midi_take","notes":[],"length_sec":2.0}}]
            }],
            "bpm":120,"project_sec":2.0
        }))
        .unwrap(),
    );
    let timeline = document
        .workspace_timeline_locked()
        .expect("MIDI item 不得让工作区时间线整体失败");
    assert_eq!(timeline.clips.len(), 1, "MIDI clip 必须仍然可见");
    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track.id == "host-track-{midi}"),
        "它的轨道必须被呈现出来（否则片段没有落脚处）"
    );
}

/// **MIDI 内容不是"在等宿主音频"。**
///
/// 【为什么这条是回归】MIDI item 在宿主里永远没有可授权的音频源，所以
/// 「缺 source_path」是它的正常形状；旧实现让它走音频占位的 pending 分支，
/// 界面上每个 MIDI item 都挂着「正在等待宿主完成音频分配」。
#[test]
fn a_midi_clip_is_ready_instead_of_waiting_for_host_audio() {
    let document = DocumentSession::new(40_005);
    let mut payload = serde_json::json!({
        "clips": [{
            "id": "ara-item-{midi}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_role": "midi_take", "midi_take_note_count": 0
        }],
    });
    document.decorate_host_media_locked(&mut payload, "");
    // 【为什么是 midi_ready 而不是 ready】两者都不是占位，但 `ready` 的读者会去
    // 要一份波形，而 MIDI item 在宿主里没有可授权的音频源（见
    // `midi_clips_report_midi_ready_not_audio_ready`）。
    assert_eq!(
        payload["clips"][0]["host_media"], "midi_ready",
        "MIDI 内容没有音频可等，不得被标成占位，也不得冒充音频就绪"
    );
    assert!(payload["clips"][0].get("wait_seconds").is_none());
}

/// **判据是 `midi_role`，不是音符数。**
///
/// 【为什么必须单独钉一条】"0 个音符 ⇒ 空 ⇒ 不是 MIDI"是最容易写出来的错误
/// 推断：用户删光音符之后那条 take **仍然**是 MIDI take（宿主 `TakeIsMidi`
/// 为真，见 `host/reaper/midi.rs` 的读回校验），只是内容为空。把判据换成
/// `midi_take_note_count > 0` 会让"删除全部音符"重新落进音频占位分支 ——
/// 正是 `test.3` 的症状（重开工程显示「正在等待宿主完成音频分配」）。
///
/// 两条断言合起来才有判据作用：有 role ⇒ `midi_ready`，没有 role ⇒ 仍是
/// 音频占位（哪怕同样写着 0 个音符）。
#[test]
fn the_midi_role_decides_not_the_note_count() {
    let document = DocumentSession::new(40_006);
    let mut with_role = serde_json::json!({
        "clips": [{ "id": "ara-item-{midi}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_role": "midi_take", "midi_take_note_count": 0 }],
    });
    document.decorate_host_media_locked(&mut with_role, "");
    assert_eq!(with_role["clips"][0]["host_media"], "midi_ready");

    let document = DocumentSession::new(40_007);
    let mut without_role = serde_json::json!({
        "clips": [{ "id": "ara-item-{other}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_take_note_count": 0 }],
    });
    document.decorate_host_media_locked(&mut without_role, "");
    assert_eq!(
        without_role["clips"][0]["host_media"], "pending",
        "没有 MIDI role 的 item 仍是音频占位 —— 音符数不是判据"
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
        .insert(key, crate::ara::AraPlaybackRegion::default());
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

fn fixture() -> (
    ModelHandle,
    Vec<Arc<ExtensionOwner>>,
    Vec<Box<u8>>,
    Vec<*const ara2_bridge::sys::ARAPlugInExtensionInstance>,
) {
    let model = ModelHandle::new();
    let document = model.session();
    *document.timeline.lock_or_recover_ranked(crate::sync::LockRank::Timeline)=Some(serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"a","name":"same-name","order":0},{"id":"b","name":"same-name","order":1}],"bpm":120,"project_sec":1,
            "clips":[{"id":"ca","name":"A","track_id":"a","start_sec":0,"length_sec":0.5,"takes":[{"id":"ta","source_path":"shared-source"}]},
                {"id":"cb","name":"B","track_id":"b","start_sec":0,"length_sec":0.5,"takes":[{"id":"tb","source_path":"shared-source"}]}]
        })).unwrap());
    let identities = vec![Box::new(0_u8), Box::new(0_u8)];
    let mut owners = vec![];
    let mut interfaces = vec![];
    for (index, id) in ["ca", "cb"].into_iter().enumerate() {
        let key = (&*identities[index] as *const u8) as u64;
        region_owners()
            .lock_or_recover()
            .register(key, document.id, index)
            .unwrap();
        document.clip_ids.lock_or_recover().insert(key, id.into());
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
        // SAFETY: 区域身份与原生extension保留到fixture销毁。
        unsafe {
            let ext = &*raw;
            ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
                ext.playbackRendererRef,
                key as *mut _,
            );
        }
        owners.push(owner);
        interfaces.push(raw);
    }
    document.model_settled.store(true, Ordering::Release);
    (model, owners, identities, interfaces)
}
/// 同名/同源不能被合成一条轨，多个renderer也不能把同一个区域重复显示。
#[test]
fn shared_source_tracks_form_one_deduplicated_document_workspace() {
    let (model, owners, ids, _) = fixture();
    let document = model.session();
    let (second, _other_owners, _other_ids, _other_interfaces) = fixture();
    assert_ne!(document.id, second.session().id);
    assert!(document
        .workspace_scope()
        .unwrap()
        .regions
        .is_disjoint(&second.session().workspace_scope().unwrap().regions));
    let extra = Arc::new(ExtensionOwner::default());
    let raw = extra
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    let key = (&*ids[0] as *const u8) as u64;
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            key as *mut _,
        );
    }
    assert_eq!(document.workspace_scope().unwrap().regions.len(), 2);
    let timeline = document.workspace_timeline().unwrap();
    assert_eq!(timeline.tracks.len(), 2);
    assert_eq!(timeline.clips.len(), 2);
    assert_eq!(timeline.tracks[0].id, "a");
    assert_eq!(timeline.tracks[1].id, "b");
    owners[0].stop_editor();
    extra.stop_editor();
    let left = document.workspace_timeline().unwrap();
    assert_eq!(left.tracks.len(), 1);
    assert_eq!(left.tracks[0].id, "b");
}
/// 宿主真正移除assignment推进scope版本，空scope不能回退成全文档；关闭doc明确拒绝。
#[test]
fn assignments_and_component_close_revoke_workspace_scope_without_global_fallback() {
    let (model, owners, ids, interfaces) = fixture();
    let document = model.session();
    let before = document.scope_revision.load(Ordering::Acquire);
    let key = (&*ids[0] as *const u8) as u64;
    unsafe {
        let ext = &*interfaces[0];
        ((*ext.playbackRendererInterface)
            .removePlaybackRegion
            .unwrap())(ext.playbackRendererRef, key as *mut _);
    }
    assert!(document.scope_revision.load(Ordering::Acquire) > before);
    owners[1].stop_editor();
    let empty = document.workspace_timeline().unwrap();
    assert!(empty.clips.is_empty());
    assert!(empty.tracks.is_empty());
    document.close();
    assert!(document.workspace_scope().is_err());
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

/// 构造"宿主报镜像窗口 `[host_start, +host_span]`、速率 1.0"的**共享几何输入**。
///
/// 【为什么在插件侧只造输入】插件不再有自带的镜像公式 —— 它已收口到
/// `hifishifter_kernel::take_geometry`（公式本身由内核的用例覆盖）。这里测的是
/// "喂进去的宿主读数对不对"，也就是投影层唯一的职责。
fn mirrored_geometry(media: Option<f64>, host_start: f64, host_span: f64) -> Option<(f64, f64)> {
    hifishifter_kernel::take_geometry::TakeGeometry {
        start_offset_sec: host_start,
        item_length_sec: host_span,
        play_rate_signed: 1.0,
        media_duration_sec: media,
        section: None,
        reversed: Some(true),
        loop_enabled: false,
    }
    .forward_source_window()
    .map(|window| (window.start(), window.end()))
}

/// F-4 实测：源长 2.0、非对称裁切 `[0.25, 1.25]`、倒放后宿主报 `D_STARTOFFS=0.75`
/// （镜像坐标）。复原必须得到正向窗口 `[0.25, 1.25]`，且**幂等**（同输入同输出），
/// 否则重建会累积镜像 = 又变正放。
#[test]
fn a_reversed_host_window_is_mirrored_back_to_the_forward_window() {
    // 宿主 [0.75, 0.75+1.0]，源长 2.0 ⇒ 正向 [2.0−1.75, 2.0−0.75] = [0.25, 1.25]。
    assert_eq!(mirrored_geometry(Some(2.0), 0.75, 1.0), Some((0.25, 1.25)));
    // 幂等：只读宿主事实，不读 clip 当前窗口，重复调用结果相同。
    assert_eq!(mirrored_geometry(Some(2.0), 0.75, 1.0), Some((0.25, 1.25)));
}

/// **越界必须夹紧**：长 item / 短媒体时镜像端点会落到媒体之外，不夹紧就写出一个
/// 越界窗口（负起点 / 超出媒体末端）。独立 App 的同类钳制同样不是静默的。
#[test]
fn an_out_of_range_reversed_host_window_is_clamped_into_the_media() {
    // 宿主窗口整体越过媒体末端：正向 [2.0−2.5, 2.0−1.5] = [−0.5, 0.5] ⇒ 夹到 [0, 0.5]。
    assert_eq!(mirrored_geometry(Some(2.0), 1.5, 1.0), Some((0.0, 0.5)));
    // 窗口完全在媒体之外 ⇒ 两端夹到同一端点，退化为零长度而不是负长度。
    assert_eq!(mirrored_geometry(Some(2.0), 5.0, 1.0), Some((0.0, 0.0)));
}

/// **媒体总长未知时不给窗口** —— 旧实现"退回原始读数"，把镜像量当成正向起点用。
///
/// 【为什么这条是本轮推翻的旧结论之一】旧用例把"退回 soffs"钉成了正确
/// （`(0.75, 1.0)` 的输入得到 `(0.0, 0.75)`），而那正是插件与 App 分歧的现场：
/// 正确窗口是 `[0.25, 1.25]`，退回之后整段内容平移 `2·soffs − D`。两侧现在给
/// **同一个**答案：不知道就不给（`None`），由调用方保留宿主镜像坐标并留读数。
#[test]
fn an_unknown_media_duration_yields_no_window() {
    assert_eq!(
        mirrored_geometry(None, 0.75, 1.0),
        None,
        "轴未知时不得把镜像量当成正向起点"
    );
}

/// **不变量：倒放镜像复原所需的媒体时长来自 ARA 源时长，不依赖"是否已授权 PCM"。**
///
/// 【为什么这是回归测试】`clip.duration_sec` / `duration_frames` /
/// `source_sample_rate` 只在 `sync_host_takes` 搬媒体身份时才写入 —— 也就是要求该
/// 片段已被 ARA 授权。分割含倒放 Take 的 Item 时，两半都还没有自己的 region，
/// 三个字段全空 ⇒ 复原拿不到 D ⇒ 保留宿主**镜像**坐标 ⇒ 内核再取一次镜像 =
/// 内容偏移/变正放（用户报障："分割含倒放 Take 的 Item 时 Take 的偏移计算有误"，
/// 独立 App 正常）。ARA 的源时长在映射阶段就存在，与授权无关。
#[test]
fn a_reversed_clip_without_authorized_media_still_restores_its_forward_window() {
    use hifishifter_kernel::state::Clip;
    // 未授权的倒放片段：没有任何"媒体身份"字段。
    let mut unclaimed: Clip = serde_json::from_value(serde_json::json!({
        "id":"ara-item-{11111111-1111-1111-1111-111111111111}","track_id":"track",
        "name":"half","start_sec":0,"length_sec":1,
        "takes":[{"id":"take","source_start_sec":0.75,"source_end_sec":1.75}]
    }))
    .unwrap();
    unclaimed.duration_sec = None;
    unclaimed.duration_frames = None;
    unclaimed.source_sample_rate = None;
    for take in &mut unclaimed.takes {
        take.duration_sec = None;
        take.duration_frames = None;
        take.source_sample_rate = None;
    }
    assert!(
        hifishifter_kernel::state::clip_source_media_duration_sec(&unclaimed).is_none(),
        "前提：未授权片段自身拿不到媒体时长（这正是缺陷的起点）"
    );

    // ARA 源时长 2.0 可用 ⇒ 复原照常成立。
    let media = reversed_media_duration(Some(2.0), &unclaimed);
    assert_eq!(media, Some(2.0));
    assert_eq!(
        mirrored_geometry(media, 0.75, 1.0),
        Some((0.25, 1.25)),
        "宿主镜像窗口 [0.75, 1.75] + 源长 2.0 ⇒ 正向 [0.25, 1.25]"
    );

    // 连 ARA 源时长也没有时，`reversed_media_duration` 明确返回 None ——
    // 调用方据此留痕，共享解算不给窗口（而不是编造一个媒体长）。
    assert_eq!(reversed_media_duration(None, &unclaimed), None);
    assert_eq!(
        mirrored_geometry(None, 0.75, 1.0),
        None,
        "没有轴就没有窗口：这一轮不呈现该片段，等宿主读数补齐"
    );
}

/// **回归：未认领的分割半段也要能拿到媒体总长。**
///
/// 【为什么这条必须单独存在】上一条测试把时长**直接传进** `reversed_forward_window`，
/// 绕过了索引 —— 于是"用 ARA 源时长"这个修复看似成立，实际在分割瞬间仍然落空：
/// 两个新 region 还没有 item GUID，`media_by_item` 里根本没有它们（`a252a119` 的
/// 缺陷）。这条钉住 `media_duration_indexes` 的**音频源 id 通路**：clip 仍是
/// `ara-clip-N`（未认领，无 GUID 键），只有 `source_path` 可用。
#[test]
fn unclaimed_split_halves_resolve_media_duration_by_audio_source_id() {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"a","name":"A","order":0}],
        "clips":[
            // 未认领：id 仍是 `ara-clip-N`，没有 item GUID 键。
            {"id":"ara-clip-7","track_id":"a","name":"half","start_sec":0,"length_sec":1,
             "takes":[{"id":"take","source_path":"src-A","source_start_sec":0.75,
                       "source_end_sec":1.75,"duration_sec":2.0}]},
            // 已认领的对照项：GUID 键与源键都该有。
            {"id":"ara-item-{G}","track_id":"a","name":"claimed","start_sec":1,"length_sec":1,
             "takes":[{"id":"take","source_path":"src-B","source_start_sec":0,
                       "source_end_sec":1,"duration_sec":3.0}]}
        ],
        "bpm":120,"project_sec":2
    }))
    .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    let (by_item, by_source) = media_duration_indexes(&timeline);
    assert!(
        by_source.get("src-A").copied() == Some(2.0),
        "未认领的半段必须能按音频源 id 取到媒体总长（这是分割偏移的根因）"
    );
    assert_eq!(by_item.get("{G}").copied(), Some(3.0));
    assert_eq!(by_source.get("src-B").copied(), Some(3.0));
}

/// 分割派生：只有**自己没源**的右半段才借父段媒体；已有源的片段不被覆盖。
///
/// 【为什么这是回归测试】此前只有清单路径做了这件事（`sync_host_takes` 的
/// `inherited_media`），渲染路径没有 ⇒ 界面显示正常、渲染出来的右半段却是无源静音。
#[test]
fn derive_split_media_lends_the_parent_media_only_to_a_sourceless_right_half() {
    let model = ModelHandle::new();
    let document = model.session();
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"a","name":"A","order":0}],
        "clips":[
            {"id":"ara-item-{P}","track_id":"a","name":"L","start_sec":0,"length_sec":0.25,
             "takes":[{"id":"tl","source_path":"shared-source","source_end_sec":0.25}]},
            {"id":"ara-item-{R}","track_id":"a","name":"R","start_sec":0.25,"length_sec":0.25,
             "takes":[{"id":"tr","source_end_sec":0.25}]},
            {"id":"ara-item-{O}","track_id":"a","name":"O","start_sec":0.5,"length_sec":0.25,
             "takes":[{"id":"to","source_path":"own-source","source_end_sec":0.25}]}
        ],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    let lineage = std::collections::HashMap::from([
        ("{R}".to_string(), "{P}".to_string()),
        ("{O}".to_string(), "{P}".to_string()),
    ]);
    derive_split_media(&mut timeline, &lineage, &|id: &str| id.to_owned());

    let right = timeline
        .clips
        .iter()
        .find(|clip| clip.id == "ara-item-{R}")
        .unwrap();
    assert_eq!(
        right.source_path.as_deref(),
        Some("shared-source"),
        "无源右半段必须借到父段媒体（渲染路径过去没有这一步）"
    );
    assert!(
        right
            .takes
            .iter()
            .all(|take| take.source_path.as_deref() == Some("shared-source")),
        "active take 也要带上，否则下一次 normalize_takes 会把扁平字段清空"
    );
    // 自己已经有源的片段不被覆盖。
    let own = timeline
        .clips
        .iter()
        .find(|clip| clip.id == "ara-item-{O}")
        .unwrap();
    assert_eq!(own.source_path.as_deref(), Some("own-source"));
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
        crate::ara::AraPlaybackRegion {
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
/// **回归（本次事故的根因）：倒放的镜像复原必须在编辑器（带 GUI namespace
/// 前缀）时间线上也生效。**
///
/// 【为什么这是根因】全仓只有 `project_host_take_facts_locked` 会做镜像复原，
/// 而它按 `strip_prefix("ara-item-")` 取宿主身份 —— 编辑器时间线的 id 带
/// `hfs-ui-{pid}-{n}-` 前缀（见 `EditorSession::rewrite_ids`），`strip_prefix`
/// 恒为 `None` ⇒ **整条投影静默空转**。于是界面上的倒放窗口停留在宿主镜像坐标
/// （0.75），而渲染路径（无前缀）复原成 0.25 —— 用户看到"倒放 Offset 逻辑不对、
/// 方向与 REAPER 相反"。
#[test]
fn reversed_facts_project_onto_a_namespaced_editor_timeline() {
    let model = ModelHandle::new();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    // `enable_takes` 同时给出方向读取所需的非空 `PCM_source` 哨兵。
    host.enable_takes(0);
    host.take_reversed.set(true);
    host.section_reports.set(true);
    // 宿主读数：item 长 1.0、速率 1.0、倒放镜像起点 0.75（媒体总长 2.0）。
    host.set_value("D_POSITION", 0.0);
    host.set_value("D_LENGTH", 1.0);
    host.set_value("D_STARTOFFS", 0.75);
    host.set_value("D_PLAYRATE", 1.0);

    let api = Arc::new(host.client());
    let track = api.ui_track(&|| true).expect("host inventory");
    let guid = track.items[0].geometry.item_id.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);

    // 文档时间线：一条 ARA clip。媒体总长来自 ARA 源（映射阶段就有，与授权无关）。
    let mut mapped: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"t","name":"T","order":0}],
        "clips":[{"id":format!("ara-item-{guid}"),"track_id":"t","name":"c","start_sec":0,
                  "length_sec":1.0,"takes":[{"id":"take","source_path":"src",
                  "source_start_sec":0.75,"source_end_sec":1.75,"duration_sec":2.0}]}],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    for clip in &mut mapped.clips {
        clip.normalize_takes();
    }
    *document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(mapped);

    // 编辑器时间线：id 带 GUI namespace 前缀 —— 与 `rewrite_ids(to_ui=true)` 同形。
    let namespace = "hfs-ui-1-1-";
    let mut editor: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":format!("{namespace}t"),"name":"T","order":0}],
        "clips":[{"id":format!("{namespace}ara-item-{guid}"),
                  "track_id":format!("{namespace}t"),"name":"c","start_sec":0,
                  "length_sec":1.0,"takes":[{"id":format!("{namespace}take"),
                  "source_path":"src","source_start_sec":0.75,"source_end_sec":1.75,
                  "duration_sec":2.0}]}],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    for clip in &mut editor.clips {
        clip.normalize_takes();
    }

    // 【为什么把断言包进 `catch_unwind`】`UiItem` 里的 `HostClipTarget` 持有
    // `Arc<NativeHost>`；若它比夹具活得久，析构会经 vtable 回访**已释放**的夹具
    // （测试进程 STATUS_ACCESS_VIOLATION，断言失败被 AV 盖掉，看不出真实原因）。
    // 本文件其它用例插入的轨道 `items.clear()`，恰好绕开了这一点。这里先收尾、
    // 再让断言失败照常冒泡 —— 于是失败时看到的是断言消息，不是访问违例。
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        document.project_host_take_facts_locked(&mut editor);
        let clip = &editor.clips[0];
        assert!(clip.reversed, "方向必须投影到带前缀的时间线上");
        assert!(
            (clip.source_start_sec - 0.25).abs() < 1e-9,
            "镜像必须复原成正向起点，got {}",
            clip.source_start_sec
        );
        assert!(
            (clip.source_end_sec - 1.25).abs() < 1e-9,
            "镜像必须复原成正向终点，got {}",
            clip.source_end_sec
        );

        // 幂等：重复投影不得累积镜像（累积 = 又变正放）。
        document.project_host_take_facts_locked(&mut editor);
        let clip = &editor.clips[0];
        assert!((clip.source_start_sec - 0.25).abs() < 1e-9);
        assert!((clip.source_end_sec - 1.25).abs() < 1e-9);
    }));
    document.close();
    drop(model);
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}
/// **回归：缺宿主几何的委托淡化必须降级，而不是让整份合成失败。**
///
/// 【为什么这是回归测试】宿主几何在 ARA-only 宿主上**恒缺**（没有原生扩展就没有
/// `D_FADE*LEN`）。此前 `project_audio_fades_locked` 直接 `?` 上抛，经
/// `ara_render_input` 让整条 renderer 永远不发布快照 —— Studio One / Cubase /
/// Nuendo / Logic 上只要有一个内容淡化，**整轨彻底静音**。而"某一段的淡化长度取不到"
/// 只是局部信息缺失：保留 ARA 自己声明的淡化，其余照常渲染。
#[test]
fn a_delegated_fade_without_host_geometry_degrades_instead_of_failing() {
    use crate::ara::AraPlaybackRegion;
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
    use crate::ara::AraPlaybackRegion;
    let document = DocumentSession::new(40_011);
    let key = 0x88_u64;
    let mut region = AraPlaybackRegion::default();
    region.audio_source_persistent_id = "ara://mapped".into();
    document.regions.lock_or_recover().insert(key, region);
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(crate::sync::LockRank::RegionItems),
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
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(host_timeline);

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

/// **回归：待定导入在下一轮清单/发布时必须转正，而不是永远挂着。**
///
/// 【现场原形】REAPER 里"文件 → 导入音频"：item 89 ms 就建成了，宿主发布 ARA 图
/// 要 212~299 ms。旧的回执用"这一轮图里有没有它"当完成门，于是把一个**已经成功**
/// 的写入判成失败（用户看到红色错误条），而波形请求又把"还没轮到"记成永久失败。
/// 现在回执只回答"item 在不在"，转正由这张账本负责。
#[test]
fn a_pending_import_resolves_on_the_next_publish() {
    let document = DocumentSession::new(40_101);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-1}".into(),
        source_path: "C:/audio/one.wav".into(),
        landed_track: Some("track".into()),
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    // ① 清单里还没有这条 item ⇒ 不转正（也不是失败，只是"还没轮到"）。
    assert!(
        document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .is_empty(),
        "清单里没有它的时候不许凭空造一条 clip"
    );
    // ② 清单到了 ⇒ 同一轮就对账成功，并且给出的 id 是时间线里那一条。
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-1}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    let resolved = document.resolve_pending_imports(
        &document
            .import_claims()
            .expect("the inventory is free in this test"),
    );
    assert_eq!(resolved.len(), 1, "下一轮发布必须把它转正");
    assert_eq!(resolved[0].item, "{IMPORT-1}");
    assert_eq!(resolved[0].clip_id, "ara-item-{IMPORT-1}");
    assert_eq!(resolved[0].landed_track.as_deref(), Some("track"));
    assert_eq!(resolved[0].source_path, "C:/audio/one.wav");
    document.close();
}

/// **回归：转正只发生一次。**
///
/// 【为什么这条要紧】账本如果只"报"不"划掉"，那么每一轮发布都会再发一条
/// `import_ready` —— 前端于是每次都触发一次规格化，用户勾了"导入后规格化"就会
/// 得到一串重复的增益。
#[test]
fn a_pending_import_is_dropped_once_resolved() {
    let document = DocumentSession::new(40_102);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-2}".into(),
        source_path: "C:/audio/two.wav".into(),
        landed_track: None,
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-2}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    assert_eq!(
        document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .len(),
        1
    );
    assert!(
        document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .is_empty(),
        "同一条导入不许被转正两次"
    );
    document.close();
}

/// **回归：等太久只发一次通知，绝不伪造 clip。**
///
/// 【为什么不能伪造】宿主的 Item 是用户能看见的既成事实，插件的占位来自宿主清单 ——
/// 两者都不是这条账本造的。账本能做的只有"说一声"，超出这句话的任何动作都会让
/// 时间线上出现一条宿主里并不存在的片段。
#[test]
fn a_stalled_import_never_fabricates_a_clip() {
    let document = DocumentSession::new(40_103);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-3}".into(),
        source_path: "C:/audio/three.wav".into(),
        landed_track: None,
        requested_at: std::time::Instant::now() - std::time::Duration::from_secs(61),
        rounds: 0,
        stall_reported: false,
    });
    let timeline = TimelineState::default();
    assert!(timeline.clips.is_empty());
    let stalled = document.take_stalled_imports(std::time::Duration::from_secs(60));
    assert_eq!(stalled.len(), 1, "超过 60 s 必须报一次");
    assert_eq!(stalled[0].0, "{IMPORT-3}");
    assert!(
        document
            .take_stalled_imports(std::time::Duration::from_secs(60))
            .is_empty(),
        "同一条只报一次"
    );
    assert!(
        !document
            .resolve_pending_imports(
                &document
                    .import_claims()
                    .expect("the inventory is free in this test")
            )
            .iter()
            .any(|done| done.item == "{IMPORT-3}"),
        "没有 region 也没有清单条目时，账本不许把它转正"
    );
    document.close();
}

/// **回归：账本被持有时，对账必须跳过而不是等它。**
///
/// 【为什么这条是"永不挂死"的判据】结构修复让"对账在持锁作用域里跑"这件事不再
/// 发生（见 `ImportClaims`）。这一条保证的是**万一它又发生**：`try_lock` 把
/// "同一线程自锁"降级成"这一轮不动 + 一行 `[import] reconcile skipped`"，
/// 而不是宿主整机未响应。对账本来就是机会性的，跳过一轮没有任何语义代价。
#[test]
fn a_busy_ledger_skips_the_reconcile() {
    let document = DocumentSession::new(40_106);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-BUSY}".into(),
        source_path: "C:/audio/busy.wav".into(),
        landed_track: None,
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    let claims = document
        .import_claims()
        .expect("the inventory is free in this test");
    // 同一线程先把账本拿在手上 —— 这正是曾经把宿主卡死的形状。
    let held = document.pending_imports.lock_or_recover();
    document.publish_pending_imports(&claims);
    assert!(
        document.pending_imports.try_lock().is_err(),
        "对账不许把别人持有的账本悄悄放掉"
    );
    drop(held);
    // 放掉之后下一轮照常对账：账本还在，只是这一轮什么都没发生。
    assert!(document.resolve_pending_imports(&claims).is_empty());
    assert!(
        document.pending_import_for_source("C:/audio/busy.wav"),
        "被跳过的那一轮不许划掉任何东西"
    );
    document.close();
}

/// **回归：导入之后的两轮清单 —— 第一轮什么都不报，第二轮才转正。**
///
/// 【为什么要走 `present_host_inventory`】这是生产里的真实时序：`import_audio_item`
/// 返回时宿主清单里已经有 item，而 region 还要 200~300 ms。于是第一轮对账只能
/// 看见"清单里有、region 没有"，第二轮才看得见 region。它同时钉住两件事：
/// 第一轮**什么都不许发**（发了就是替用户画一条假的"已就绪"），第二轮**必须**转正。
#[test]
fn the_first_inventory_pass_after_an_import_reports_nothing() {
    let document = DocumentSession::new(40_105);
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    // 清单非空（否则 `present_host_inventory` 在开口就早退），但**不含**这条导入。
    let mut other = api.ui_track(&|| true).unwrap();
    other.id = "other".into();
    other.items[0].geometry.item_id = "{SOMETHING-ELSE}".into();
    let other_guid = other.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(other_guid, other);

    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-LATE}".into(),
        source_path: "C:/audio/late.wav".into(),
        landed_track: Some("track".into()),
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });
    let mut timeline = TimelineState::default();
    document.present_host_inventory(&mut timeline, "");
    assert!(
        document.pending_import_for_source("C:/audio/late.wav"),
        "第一轮清单里还没有它：账本必须原样留着，不许提前划掉"
    );

    // 第二轮：宿主清单到了。
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-LATE}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    document.present_host_inventory(&mut timeline, "");
    assert!(
        !document.pending_import_for_source("C:/audio/late.wav"),
        "第二轮必须转正：账本被划掉、`import_ready` 已发出"
    );
    assert!(
        timeline
            .clips
            .iter()
            .any(|clip| clip.id == "ara-item-{IMPORT-LATE}"),
        "转正之后时间线里必须有这条占位 clip"
    );
    document.close();
}

/// **回归：一次导入不许把清单函数锁死。**
///
/// 【现场原形】REAPER ARA 里"文件 → 导入音频"：item 建成几百毫秒之后宿主整体未响应，
/// Windows 记录 `AppHangB1`，状态栏同时报
/// `BackendInvokeError: … plugin_get_apply_state` —— 那是宿主线程停止泵消息 **30 s 之后**
/// 的读数，不是原因。
///
/// 【为什么这条用例必须走 `present_host_inventory`】缺陷不在对账逻辑里，而在**组合**里：
/// `present_host_inventory` 曾从 `ui_tracks.lock_or_recover()` 那一行起整段持有 guard，
/// 并在函数末尾调对账；对账为了回答"这条 item 在不在清单里"**再取一次** `ui_tracks`。
/// `std::sync::Mutex` 不可重入 ⇒ 同一线程自锁。现在两张表都是 Arc 快照
/// （见 `DocumentSession` 的字段说明），这条用例钉住"整段持有 guard"不会回来。
/// 单独调 `resolve_pending_imports` 的用例永远看不到旧缺陷 —— 这正是上一轮四条待定
/// 导入用例全绿、现场却必挂的原因。
///
/// 【为什么要一个线程加超时】自锁的表现是"永不返回"，直接调用的失败形态是整个测试
/// 进程挂死 —— 那在 CI 上只会变成一次超时，看不出是哪一条。这里把"没有返回"本身
/// 变成断言。
#[test]
fn an_import_does_not_deadlock_the_inventory_pass() {
    let document = Arc::new(DocumentSession::new(40_104));
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let mut item = track.items[0].clone();
    item.geometry.item_id = "{IMPORT-LOCK}".into();
    track.items = vec![item];
    let guid = track.guid.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(guid, track);
    document.begin_pending_import(crate::render::document::PendingImport {
        item: "{IMPORT-LOCK}".into(),
        source_path: "C:/audio/lock.wav".into(),
        landed_track: Some("track".into()),
        requested_at: std::time::Instant::now(),
        rounds: 0,
        stall_reported: false,
    });

    let (done, wait) = std::sync::mpsc::channel();
    let worker = {
        let document = Arc::clone(&document);
        std::thread::spawn(move || {
            let mut timeline = TimelineState::default();
            document.present_host_inventory(&mut timeline, "");
            let _ = done.send(());
            document.close();
        })
    };
    let returned = wait.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
    // 【不 join】自锁时它会永远停在那把锁上；join 只会把失败形态重新变回"进程挂死"。
    drop(worker);
    assert!(
            returned,
            "present_host_inventory 在有待定导入时没有返回：它在自己的 ui_tracks 作用域里又取了一次同一把锁"
        );
}
// ── 稀疏淡变补丁（第八轮 §2.4.2 / §2.4.3）────────────────────────────

/// 两条 clip 的时间线，淡变都非 0 —— 补丁的对照组。
fn fade_timeline(ids: &[&str]) -> TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "t", "name": "t", "order": 0}],
        "clips": ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": *id,
                    "track_id": "t",
                    "name": *id,
                    "start_sec": 0.0,
                    "length_sec": 1.0,
                    "fade_in_sec": 0.25,
                    "fade_out_sec": 0.5,
                    "auto_fade_in_sec": 0.1,
                    "snap_offset_sec": 0.125,
                })
            })
            .collect::<Vec<_>>(),
        "bpm": 120.0,
        "project_sec": 1.0,
    }))
    .unwrap()
}

fn host_fields(fade_in: f64) -> ClipFadeFields {
    ClipFadeFields {
        item_gain: 1.0,
        fade_in_sec: fade_in,
        ..ClipFadeFields::default()
    }
}

/// **回归：补丁只覆盖它说得出来的那几条。**
///
/// 【现场原形】宿主几何缓存这一轮只覆盖了一部分 clip（其余还没求解出来）。旧实现
/// 交出的是一整份时间线，于是没覆盖到的那几条被写成装配刚产出的 0 —— 用户看到
/// 「只有一部分 clip 的淡变闪了」。
#[test]
fn a_partial_projection_never_overwrites_an_unprojected_clip() {
    let mut timeline = fade_timeline(&["ui-ara-item-a", "ui-ara-item-b"]);
    let projection = FadeProjection {
        revision: 7,
        expected: 2,
        clips: [("ara-item-a".to_string(), host_fields(0.9))]
            .into_iter()
            .collect(),
    };
    apply_fade_projection(&mut timeline, &projection, "ui-");
    assert_eq!(timeline.clips[0].fade_in_sec, 0.9, "覆盖到的那条按宿主更新");
    assert_eq!(
        timeline.clips[1].fade_in_sec, 0.25,
        "没覆盖到的那条一个字都不许动"
    );
    assert_eq!(timeline.clips[1].fade_out_sec, 0.5);
    assert_eq!(timeline.clips[1].auto_fade_in_sec, 0.1);
    assert_eq!(timeline.clips[1].snap_offset_sec, 0.125);
}

/// 全覆盖时宿主值必须落地 —— 防止「为了不写 0 干脆不写」。
#[test]
fn a_full_projection_still_applies_the_host_values() {
    let mut timeline = fade_timeline(&["ui-ara-item-a", "ui-ara-item-b"]);
    let projection = FadeProjection {
        revision: 9,
        expected: 2,
        clips: [
            ("ara-item-a".to_string(), host_fields(0.9)),
            ("ara-item-b".to_string(), host_fields(0.0)),
        ]
        .into_iter()
        .collect(),
    };
    assert_eq!(projection.covered(), 2);
    apply_fade_projection(&mut timeline, &projection, "ui-");
    assert_eq!(timeline.clips[0].fade_in_sec, 0.9);
    assert_eq!(
        timeline.clips[1].fade_in_sec, 0.0,
        "宿主**明确说** 0 的时候必须写 0：空补丁与 0 值补丁是两件事"
    );
}

/// **本轮的契约：空补丁 ≠ 全 0 补丁。**
///
/// 【为什么这条是本轮的核心】旧实现把「这一轮没有几何」表达成「一整份淡变为 0 的
/// 时间线」，于是「没有答案」被读成「答案是 0」。这条用例把两者钉成不同的类型：
/// `clips` 为空 ⇒ 一个字段都不许变。
#[test]
fn an_empty_projection_is_not_a_zero_projection() {
    let before = fade_timeline(&["ui-ara-item-a", "ui-ara-item-b"]);
    let mut after = before.clone();
    let projection = FadeProjection {
        revision: 11,
        expected: 2,
        clips: std::collections::BTreeMap::new(),
    };
    assert_eq!(projection.covered(), 0);
    assert!(
        projection.clips.is_empty(),
        "空补丁必须是空的，不是一份全 0 的时间线"
    );
    apply_fade_projection(&mut after, &projection, "ui-");
    for (left, right) in before.clips.iter().zip(after.clips.iter()) {
        assert_eq!(left.fade_in_sec, right.fade_in_sec);
        assert_eq!(left.fade_out_sec, right.fade_out_sec);
        assert_eq!(left.auto_fade_in_sec, right.auto_fade_in_sec);
        assert_eq!(left.auto_fade_out_sec, right.auto_fade_out_sec);
        assert_eq!(left.snap_offset_sec, right.snap_offset_sec);
    }
}

/// 命名空间不匹配的 clip 永远不在补丁的管辖范围内（跨文档 / 跨实例的 id 不许互串）。
#[test]
fn a_clip_outside_the_namespace_is_never_touched() {
    let mut timeline = fade_timeline(&["other-ara-item-a"]);
    let projection = FadeProjection {
        revision: 3,
        expected: 1,
        clips: [("ara-item-a".to_string(), host_fields(0.9))]
            .into_iter()
            .collect(),
    };
    apply_fade_projection(&mut timeline, &projection, "ui-");
    assert_eq!(timeline.clips[0].fade_in_sec, 0.25);
}

/// **WP-5 回归：旧的 `region_items → ui_tracks` 反向取锁不再阻塞。**
///
/// 现场的三锁环里，`publish_host_audio` 先持 `region_items` 再等 `ui_tracks`，
/// 而 `present_host_inventory` 正持着 `ui_tracks` 等 `region_items`。现在两张表
/// 都是 Arc 快照：读者只在 clone 的那一刻取锁，不跨表持有。这里让一个线程持着
/// `ui_tracks` 再取 `region_items`，同时让发布线程跑完 —— 旧实现会在后者等
/// `ui_tracks` 时把两边一起锁死。
#[test]
fn publish_host_audio_does_not_block_region_items() {
    use std::sync::mpsc;
    let document = Arc::new(DocumentSession::new(40_105));
    let (holding, holding_rx) = mpsc::channel();
    let (proceed, proceed_rx) = mpsc::channel();
    let (holder_done, holder_done_rx) = mpsc::channel();
    let holder = {
        let document = Arc::clone(&document);
        std::thread::spawn(move || {
            let tracks = document
                .ui_tracks
                .lock_or_recover_ranked(crate::sync::LockRank::UiTracks);
            let _ = holding.send(());
            let _ = proceed_rx.recv_timeout(std::time::Duration::from_secs(5));
            // 旧 publish_host_audio 会持 region_items 等 ui_tracks；若它仍那样，
            // 这一句将永远拿不到 region_items。
            let _items = document
                .region_items
                .lock_or_recover_ranked(crate::sync::LockRank::RegionItems);
            drop(tracks);
            let _ = holder_done.send(());
        })
    };
    assert!(holding_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .is_ok());
    let (published, published_rx) = mpsc::channel();
    let publisher = {
        let document = Arc::clone(&document);
        std::thread::spawn(move || {
            let _ = document.publish_host_audio(None);
            let _ = published.send(());
        })
    };
    // 给发布线程时间走到第二张表；旧实现在这里会卡在 ui_tracks 上。
    std::thread::sleep(std::time::Duration::from_millis(80));
    let _ = proceed.send(());
    assert!(
        published_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .is_ok(),
        "publish_host_audio 没有返回：它仍持着 region_items 等 ui_tracks"
    );
    assert!(
        holder_done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .is_ok(),
        "持 ui_tracks 的线程拿不到 region_items：快照仍在跨表持锁"
    );
    // 失败时这里会挂死；成功后线程都已结束。
    if !holder.is_finished() || !publisher.is_finished() {
        return;
    }
    let _ = holder.join();
    let _ = publisher.join();
}

/// **WP-5 回归：三线程重现 00:36:38 的三角，旧实现挂死、新实现有界完成。**
///
/// T1 持 `transaction` 走 `workspace_timeline_locked`（transaction → timeline →
/// region_items），T2 走 `publish_host_audio`（快照），T3 走
/// `present_host_inventory`（旧实现持 ui_tracks → 再取 region_items）。
#[test]
fn three_thread_lock_order_no_cycle() {
    use std::sync::mpsc;
    let document = Arc::new(DocumentSession::new(40_106));
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    *document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(TimelineState::default());
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let (done, done_rx) = mpsc::channel();
    const ROUNDS: usize = 40;
    let mut threads = Vec::new();
    {
        let document = Arc::clone(&document);
        let barrier = Arc::clone(&barrier);
        let done = done.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                barrier.wait();
                let _transaction = document.transaction.lock_or_recover_named(
                    crate::sync::DOCUMENT_TRANSACTION,
                    crate::sync::LockRank::Transaction,
                );
                let _ = document.workspace_timeline_locked();
            }
            let _ = done.send(());
        }));
    }
    {
        let document = Arc::clone(&document);
        let barrier = Arc::clone(&barrier);
        let done = done.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                barrier.wait();
                let _ = document.publish_host_audio(None);
            }
            let _ = done.send(());
        }));
    }
    {
        let document = Arc::clone(&document);
        let barrier = Arc::clone(&barrier);
        let done = done.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                barrier.wait();
                let mut timeline = TimelineState::default();
                document.present_host_inventory(&mut timeline, "");
            }
            let _ = done.send(());
        }));
    }
    for worker in 0..3 {
        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .is_ok(),
            "worker {worker} 没有在有界时间内完成：三线程锁环仍然存在"
        );
    }
    for thread in threads {
        let _ = thread.join();
    }
}

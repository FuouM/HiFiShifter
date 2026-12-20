use super::*;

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

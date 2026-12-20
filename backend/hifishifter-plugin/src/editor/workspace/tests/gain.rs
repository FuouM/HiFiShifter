use super::*;

/// **Regression: the payload field the frontend reads (`clip_gain`) must be written by the host
/// projection.** `display_item_gain` once wrote only the `skip_serializing` `gain`, so the payload
/// kept the old value and the completion gate judged a successful write as failed.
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

/// **Regression: the two gain layers keep separate fields in the payload; neither may stand in
/// for the other.** A projection once wrote the item gain into the take layer, so the payload's
/// take volume was a copy of the item volume.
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
    // Take ids carry a namespace prefix in the payload; the projection matches by suffix (see
    // `decorate_item_gain`).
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

/// **Regression: when the take is not recognised, skip the take layer instead of using item gain.**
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

/// **Regression: item gain is written to the item layer only, never to the take projection.**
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
        (clip.gain() - 0.5).abs() < 1e-6,
        "clip.gain 是 take 投影，不能被 item 增益覆盖"
    );
    assert!((clip.takes[0].gain - 0.5).abs() < 1e-6);
}

/// **Regression: the host take volume survives one normalize.**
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

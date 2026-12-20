use super::*;

/// 一根根轨 + 两条有源的 clip。
fn timeline() -> TimelineState {
    let mut timeline = TimelineState::default();
    timeline.tracks = serde_json::from_value(serde_json::json!([
        {"id":"root","name":"root","order":0,"compose_enabled":true,
         "pitch_analysis_algo":"nsf_hifigan_onnx"}
    ]))
    .expect("root track");
    timeline.clips = serde_json::from_value(serde_json::json!([
        {"id":"ara-item-a","track_id":"root","name":"a","start_sec":0.0,
         "length_sec":1.0,"source_path":"C:/hifishifter-tests/params/take.wav",
         "takes":[{"id":"ta","source_start_sec":0.0,"source_end_sec":1.0}]},
        {"id":"ara-item-b","track_id":"root","name":"b","start_sec":1.0,
         "length_sec":1.0,"source_path":"C:/hifishifter-tests/params/take.wav",
         "takes":[{"id":"tb","source_start_sec":1.0,"source_end_sec":2.0}]}
    ]))
    .expect("clips");
    timeline
}

fn seeded() -> TimelineState {
    let mut timeline = timeline();
    timeline.ensure_params_for_root("root");
    let content = crate::pitch_analysis::build_root_pitch_key(&timeline, "root");
    let layout = crate::pitch_analysis::build_root_pitch_layout_key(&timeline, "root");
    let entry = timeline
        .params_by_root_track
        .get_mut("root")
        .expect("root entry");
    entry.pitch_orig_key = Some(content);
    entry.pitch_layout_key = Some(layout);
    entry.pitch_orig = vec![1.0; 16];
    entry.pitch_edit = vec![2.0; 16];
    timeline
}

/// **I7：读一次参数不改任何状态。**
///
/// 【为什么必须钉】旧实现把"发现键变了就清键 + 打 INVALIDATE"放在
/// `ensure_params_for_root` 里，而它的唯一调用者是参数取数（GUI 每秒 6 次 × 3 个
/// 参数）。于是任何一次投影不一致都会被**读**放大成每秒数次的整轨重组装 ——
/// 现场 389 条 INVALIDATE / 86 s。
#[test]
fn a_thousand_param_reads_never_invalidate_the_pitch_cache() {
    let mut timeline = seeded();
    let before = timeline.params_by_root_track["root"].pitch_orig_key.clone();
    assert!(before.is_some(), "前提：键已置位");
    for _ in 0..1000 {
        timeline.ensure_params_for_root("root");
    }
    let after = &timeline.params_by_root_track["root"];
    assert_eq!(after.pitch_orig_key, before, "读路径不得清键");
    // 长度按"当前工程长度"补齐（这是**存储**，不是内容）；内容必须逐值不变。
    assert_eq!(
        after.pitch_orig.len(),
        timeline.target_param_frames(timeline.frame_period_ms())
    );
    assert_eq!(
        &after.pitch_orig[..16],
        &[1.0_f32; 16][..],
        "曲线不得被读路径改写"
    );
    assert_eq!(&after.pitch_edit[..16], &[2.0_f32; 16][..]);
}

/// **写路径失效：变一次、清一次、不重复计。**
#[test]
fn a_projection_change_invalidates_exactly_once() {
    let mut timeline = seeded();
    assert_eq!(
        timeline.invalidate_pitch_caches_for_projection_change(),
        0,
        "投影没变 ⇒ 一个字段都不动"
    );
    assert!(timeline.params_by_root_track["root"]
        .pitch_orig_key
        .is_some());

    // 移动一条 clip：布局键变（内容键不变 —— 移动不该让分析缓存失效）。
    timeline.clips[0].start_sec += 1.0;
    assert_eq!(timeline.invalidate_pitch_caches_for_projection_change(), 1);
    let entry = &timeline.params_by_root_track["root"];
    assert!(
        entry.pitch_orig_key.is_some(),
        "纯布局变化不得丢掉内容键：曲线仍然描述同一份内容，只是落在旧窗口上"
    );
    assert!(
        matches!(
            crate::editor::pitch_ledger::state_of(entry, "some-other-layout"),
            crate::state::OriginalPitchState::Stale { .. }
        ),
        "但它必须被推导成 Stale（布局键为空）"
    );
    assert!(
        entry.pitch_layout_key.is_none(),
        "布局键必须作废（下一轮重新组装）"
    );
    assert_eq!(entry.pitch_orig.len(), 16, "曲线是用户数据，必须保留");

    assert_eq!(
        timeline.invalidate_pitch_caches_for_projection_change(),
        0,
        "已经清过 ⇒ 不重复计"
    );
}

/// 静音改变投影成员 ⇒ 失效（否则"静音了但曲线还在"）。
#[test]
fn muting_a_clip_invalidates_the_projection() {
    let mut timeline = seeded();
    timeline.clips[1].muted = true;
    assert_eq!(timeline.invalidate_pitch_caches_for_projection_change(), 1);
}

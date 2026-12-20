use super::*;

/// 参考线命令的曲线来自**这条 clip 自己的内容缓存**，并且没分析到就不返回 payload。
///
/// 【为什么不再切根轨道合成线】根轨道的 `pitch_orig` 是单值合成：两条 clip 重合
/// 时同一帧只有一个值赢，音高参考块还会整段盖掉原声。参数编辑器要的恰恰是"每条
/// clip 自己的那条线" —— 重合与覆盖时它才是唯一信息。App 一直用的是 per-clip
/// 内容缓存，插件此前切合成线，于是同一份工程在两端画出的参考线不一样。
///
/// 【为什么钉死"没数据就不发"】把全 0 当曲线发回去会让前端把"还没算"缓存成
/// "就是没有"，而参考线不会取第二次（见 `useClipPitchHydration` 的 requested 集合）。
#[test]
fn the_pitch_reference_curve_comes_from_the_clip_content_cache() {
    use hifishifter_kernel::pitch_clip::{
        clip_pitch_cache_key, store_clip_pitch_cache, CachedClipPitch,
    };
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, clip, period) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        // 夹具的 clip 只有 4 个采样点；给它一个可分辨的时间窗（50 ms 起、100 ms 长）。
        clip.start_sec = 0.05;
        clip.length_sec = 0.1;
        clip.source_start_sec = 0.0;
        clip.source_end_sec = 0.1;
        clip.playback_rate = 1.0;
        // 【内容身份必须独一无二】音高缓存是**进程级**的，而这个夹具的源 id
        // （`ara://source`）被几十条测试共用。用默认身份种一条缓存，会把
        // "这份内容已经分析好了"泄漏给所有同源测试 —— 那种失败会随调度顺序
        // 出现或消失，是最难查的一类。这里给它一个只属于本用例的令牌。
        clip.set_content_identity(
            hifishifter_kernel::state::ClipContentIdentity::from_published_token(
                "test://clip-pitch-command",
            ),
        );
        let snapshot = clip.clone();
        (clip_id, snapshot, timeline.frame_period_ms().max(0.1))
    };

    // ① 没有缓存 ⇒ 一条 payload 都不回（绝不发全 0 曲线）。
    let empty = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    assert_eq!(
        empty["payloads"].as_array().unwrap().len(),
        0,
        "分析未完成时不得回一条全 0 曲线：{empty}"
    );

    // ② 种一份"分析已完成"的缓存（唯一写入点），命令必须按 clip 窗口切出它。
    let key = clip_pitch_cache_key(&clip, period).expect("clip has a content identity");
    let mut midi = Vec::with_capacity(200);
    for index in 0..200 {
        midi.push(if index % 2 == 0 { 57.0_f32 } else { 59.0_f32 });
    }
    store_clip_pitch_cache(CachedClipPitch {
        key,
        midi,
        level: vec![1.0; 200],
    });

    let payload = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let payloads = payload["payloads"].as_array().unwrap();
    assert_eq!(
        payloads.len(),
        1,
        "有内容缓存的 clip 必须回一条 payload：{payload}"
    );
    assert_eq!(payloads[0]["clip_id"], json!(clip_id));
    assert!((payloads[0]["curve_start_sec"].as_f64().unwrap() - 0.05).abs() < 1e-9);
    assert!((payloads[0]["frame_period_ms"].as_f64().unwrap() - period).abs() < 1e-9);
    // 曲线描述的是 clip 现在消费的那一段源 —— 前端据此判断"移动算不算失效"。
    let window = payloads[0]["source_window_sec"].as_array().unwrap();
    assert!((window[0].as_f64().unwrap() - 0.0).abs() < 1e-9);
    assert!((window[1].as_f64().unwrap() - 0.1).abs() < 1e-9);
    let curve = payloads[0]["midi_curve"].as_array().unwrap();
    let expected = (((0.1_f64 * 1000.0) / period).round()).max(1.0) as usize;
    assert_eq!(curve.len(), expected);
    assert_eq!(curve[0], json!(57.0));
    assert_eq!(curve[1], json!(59.0));
}
/// 装一条"分析已完成、几何可分辨"的参考线 clip。
///
/// 【为什么每轮都重新种缓存】音高缓存按 `(内容身份, 消费窗口)` 取键：几何一变，
/// 旧缓存就再也命中不了。要考"几何变了会领新序号"，就得让新几何也有缓存 ——
/// 否则命令会因为"曲线算不出来"直接不回 payload，测到的就不是序号语义。
fn seed_pitch_reference_clip(
    editor: &EditorSession,
    token: &str,
    start_sec: f64,
    length_sec: f64,
) -> (String, f64) {
    use hifishifter_kernel::pitch_clip::{
        clip_pitch_cache_key, store_clip_pitch_cache, CachedClipPitch,
    };
    let (clip_id, clip, period) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        clip.start_sec = start_sec;
        clip.length_sec = length_sec;
        clip.source_start_sec = 0.0;
        clip.source_end_sec = length_sec;
        clip.playback_rate = 1.0;
        // 见上一条用例：缓存是进程级的，令牌必须只属于本用例。
        clip.set_content_identity(
            hifishifter_kernel::state::ClipContentIdentity::from_published_token(token),
        );
        let snapshot = clip.clone();
        (clip_id, snapshot, timeline.frame_period_ms().max(0.1))
    };
    let key = clip_pitch_cache_key(&clip, period).expect("clip has a content identity");
    let frames = (((length_sec * 1000.0) / period).round().max(2.0) as usize) * 4;
    let midi = (0..frames)
        .map(|index| if index % 2 == 0 { 57.0_f32 } else { 59.0_f32 })
        .collect();
    store_clip_pitch_cache(CachedClipPitch {
        key,
        midi,
        level: vec![1.0; frames],
    });
    (clip_id, period)
}

/// 补取与推送**共用同一个序号空间**（I6）。
///
/// 【为什么这条不能只靠"窗口校验"】窗口只回答"这份描述的是不是当前几何"，
/// 回答不了"这份比手上的旧"。两条通道各发一份**同一个窗口**、内容却更旧的曲线时，
/// 窗口比对会同时接受两者。序号是唯一能排序的读数，而它只有在两条通道**都带**
/// 序号时才成立 —— 补取此前不带，于是版本守卫对它完全失效。
#[test]
fn a_pull_returns_the_same_emit_seq_as_the_last_push() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, _period) =
        seed_pitch_reference_clip(&editor, "test://clip-pitch-emit-stable", 0.05, 0.1);

    let first = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let second = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let a = &first["payloads"][0];
    let b = &second["payloads"][0];
    assert_eq!(
        a["emit_seq"], b["emit_seq"],
        "同一份几何连取两次必须是同一代：{first} / {second}"
    );
    assert_eq!(a["geometry_key"], b["geometry_key"]);
    assert!(
        a["emit_seq"].as_u64().unwrap_or(0) >= 1,
        "序号从 1 起（0 保留给「没有身份」）：{first}"
    );
    // 补取认领的那一代必须与推送侧看到的身份逐字段相同。
    let clip = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        timeline
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .unwrap()
            .clone()
    };
    let (key, seq) = editor.clip_pitch_emit_identity(&clip);
    assert_eq!(a["geometry_key"].as_u64(), Some(key));
    assert_eq!(a["emit_seq"].as_u64(), Some(seq));
}

/// 几何变了 ⇒ 补取必须领一个**更大**的序号，并且窗口跟着新几何走（I7）。
#[test]
fn a_pull_for_a_stale_geometry_allocates_a_new_seq() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, _period) =
        seed_pitch_reference_clip(&editor, "test://clip-pitch-emit-stale", 0.05, 0.1);
    let before = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let before_seq = before["payloads"][0]["emit_seq"].as_u64().unwrap();

    // 拉伸：长度 0.1 → 0.2（源窗口随之变成 [0, 0.2)）。
    let (_, _period) =
        seed_pitch_reference_clip(&editor, "test://clip-pitch-emit-stale", 0.05, 0.2);
    let after = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let after_seq = after["payloads"][0]["emit_seq"].as_u64().unwrap();
    assert!(
        after_seq > before_seq,
        "几何变了必须领新序号（before={before_seq} after={after_seq}）：{after}"
    );
    let window = after["payloads"][0]["source_window_sec"]
        .as_array()
        .unwrap();
    assert!((window[0].as_f64().unwrap() - 0.0).abs() < 1e-9);
    assert!(
        (window[1].as_f64().unwrap() - 0.2).abs() < 1e-9,
        "窗口必须跟到新几何：{after}"
    );
}

use super::*;
use crate::state::{Clip, TimelineState};

/// 最小可用的 Clip（与 `pitch_editing::tests::make_clip` 逐字段同口径；
/// `Clip` 未实现 `Default`，必须完整构造）。
fn make_clip(id: &str, start: f64, len: f64) -> Clip {
    Clip {
        loop_period_sec: None,
        id: id.to_string(),
        takes: vec![],
        active_take_id: None,
        clip_playback_rate: 1.0,
        track_id: "root".to_string(),
        name: id.to_string(),
        start_sec: start,
        length_sec: len,
        color: "blue".to_string(),
        source_path: Some("a.wav".to_string()),
        source_path_relative: None,
        duration_sec: Some(len),
        duration_frames: None,
        source_sample_rate: Some(44_100),
        source_file_mtime: None,
        source_file_size: None,
        source_file_fingerprint: None,
        content_id: None,
        content_identity: None,
        waveform_preview: None,
        pitch_range: None,
        gain: 1.0,
        clip_gain: 1.0,
        muted: false,
        source_start_sec: 0.0,
        source_end_sec: len,
        playback_rate: 1.0,
        reversed: false,
        channel_mode: 0,
        source_channels: None,
        loop_enabled: false,
        snap_offset_sec: 0.0,
        fade_in_sec: 0.0,
        fade_out_sec: 0.0,
        fade_in_curve: "sine".to_string(),
        fade_out_curve: "sine".to_string(),
        fade_in_shape: 0.0,
        fade_out_shape: 0.0,
        fade_in_dir: 0.0,
        fade_out_dir: 0.0,
        fade_in_s: 0.0,
        fade_out_s: 0.0,
        auto_fade_in_sec: 0.0,
        auto_fade_out_sec: 0.0,
        extra_curves: None,
        extra_params: None,
        formant_morph: None,
        group_id: None,
        midi_fill_gaps: false,
        midi_note_data: None,
        midi_take: None,
    }
}

/// 最小可用的 Track（`Track` 未实现 `Default`；借用 `add_track` 的默认值）。
fn make_track(id: &str) -> crate::state::Track {
    let mut tl = TimelineState::default();
    tl.add_track(Some(id.to_string()), None, None);
    tl.tracks.into_iter().next().expect("track just added")
}

#[test]
fn dyn_key_changes_with_clip_geometry() {
    let mut tl = TimelineState::default();
    let track = make_track("root");
    tl.tracks = vec![track];
    tl.clips.push(make_clip("c1", 0.0, 1.0));
    let k1 = build_root_dyn_key(&tl, "root", GainScope::AppOwned);

    // 仅移动位置也应改变键（窗口映射随之变化）。
    tl.clips[0].start_sec = 2.0;
    let k2 = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(k1, k2);

    // 增益变化同样改变键（融合权重依赖它）。
    tl.clips[0].gain = 0.5;
    let k3 = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(k2, k3);

    // 无变化时稳定。
    assert_eq!(k3, build_root_dyn_key(&tl, "root", GainScope::AppOwned));
}

/// **四种几何手势都必须改变溯源键** —— 参数编辑器的「拖拽期间搬运基线、
/// 直到基线反映新几何为止」依赖这条性质（见 `ParamFramesPayload.dyn_orig_key`）。
///
/// 任何一类手势漏掉都会让映射在提交后**永不撤下**（新基线被再搬一次 =
/// 加倍错位），也就是用户报告的"松手闪一下"。
#[test]
fn dyn_key_changes_for_every_clip_gesture() {
    let mut tl = TimelineState::default();
    tl.tracks = vec![make_track("root")];
    tl.clips.push(make_clip("c1", 1.0, 2.0));
    let baseline_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);

    // ① 移动：只有 start_sec 变。
    tl.clips[0].start_sec = 3.0;
    let moved_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(baseline_key, moved_key, "移动必须改变溯源键");

    // ② Slip：起点/长度/速率都不变，只有源窗口平移。
    tl.clips[0].source_start_sec = 5.0;
    tl.clips[0].source_end_sec = 7.0;
    let slipped_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(moved_key, slipped_key, "Slip 必须改变溯源键");

    // ③ 拉伸：源窗口不动，长度与速率同时变（内容跨度为常量）。
    tl.clips[0].length_sec = 4.0;
    tl.clips[0].playback_rate = 0.5;
    let stretched_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(slipped_key, stretched_key, "拉伸必须改变溯源键");

    // ④ 延伸/截短：速率不变，长度与源窗口终点一起变。
    tl.clips[0].length_sec = 3.0;
    tl.clips[0].source_end_sec = 6.0;
    let trimmed_key = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(stretched_key, trimmed_key, "延伸/截短必须改变溯源键");

    // 无变化时稳定（拖拽期间后端几何被冻结 ⇒ 键必须恒定，映射才有意义）。
    assert_eq!(
        trimmed_key,
        build_root_dyn_key(&tl, "root", GainScope::AppOwned)
    );
}

/// 能量域融合的口径守护（文件头"电平的物理口径"的逐条断言）。
///
/// 单 clip：基线 = 电平 × clip 增益（静态增益必须兑现到基线里 ——
/// 旧实现把它当权重、被加权平均约掉，clip 增益 0.5 的轨道上"画 1.0"
/// 只得到参考电平的一半）。
#[test]
fn fuse_energy_includes_clip_gain_and_overlaps_as_energy_sum() {
    use super::fuse_level_energy;
    // 单 clip，电平恒 0.5、增益 0.25 → fused = 0.125（不是 0.5）。
    let fused = fuse_level_energy(4, vec![(0usize, 0.25f64, vec![0.5f32, 0.5, 0.5, 0.5])]);
    for v in &fused {
        assert!((v - 0.125).abs() < 1e-6, "got {v}");
    }

    // 两个等电平 clip 完全重叠 → sqrt(2) × l × g（不是加权平均的 l×g）。
    let fused = fuse_level_energy(
        4,
        vec![
            (0usize, 1.0f64, vec![0.5f32, 0.5, 0.5, 0.5]),
            (0usize, 1.0f64, vec![0.5f32, 0.5, 0.5, 0.5]),
        ],
    );
    for v in &fused {
        assert!(
            (v - (0.5f32 * std::f64::consts::SQRT_2 as f32)).abs() < 1e-6,
            "got {v}"
        );
    }

    // 相邻不重叠：各自贡献自己的能量。
    let fused = fuse_level_energy(
        4,
        vec![
            (0usize, 1.0f64, vec![0.5f32, 0.5]),
            (2usize, 1.0f64, vec![1.0f32, 1.0]),
        ],
    );
    assert!((fused[0] - 0.5).abs() < 1e-6);
    assert!((fused[2] - 1.0).abs() < 1e-6);
    assert_eq!(fused.len(), 4);
}

/// 两层增益与 scope 都必须进入 dyn 缓存键。
#[test]
fn dyn_key_hashes_both_gain_layers_and_scope() {
    let mut tl = TimelineState::default();
    tl.tracks = vec![make_track("root")];
    tl.clips.push(make_clip("c1", 0.0, 1.0));
    let base = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    tl.clips[0].clip_gain = 2.0;
    let item_changed = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(base, item_changed, "item gain 必须使缓存失效");
    tl.clips[0].gain = -0.5;
    let take_changed = build_root_dyn_key(&tl, "root", GainScope::AppOwned);
    assert_ne!(
        item_changed, take_changed,
        "take gain（含极性）必须使缓存失效"
    );
    let host_scope = build_root_dyn_key(&tl, "root", GainScope::HostOwned);
    assert_ne!(take_changed, host_scope, "scope 必须进入缓存键");
}

/// ★ 量纲守护：基线必须是**绝对电平**，不得被任何归一化改写。
///
/// 回归：历史实现把融合结果除以"99 百分位参考电平"，于是 1.0 的含义从
/// "0 dBFS"变成"本组最响的段落"，DAW 里 −4.7 dB（0.582）的一段被读成
/// 1.126 —— 用户的外部测量与 HiFiShifter 的读数对不上。
#[test]
fn fused_level_is_absolute_not_normalized() {
    use super::fuse_level_energy;
    // −4.7 dB 的稳态段（10^(−4.7/20) = 0.5819…）必须原样保留，
    // 无论同组还有多响的段落存在。
    let db = -4.7f64;
    let level = 10f64.powf(db / 20.0) as f32;
    assert!((level - 0.5819).abs() < 1e-3, "got {level}");

    // 同组里夹一段满量程（0 dBFS）的响段：归一化实现会把 quiet 段抬到 ~1.72。
    let fused = fuse_level_energy(
        4,
        vec![(0usize, 1.0f64, vec![level, level, 1.0f32, 1.0f32])],
    );
    assert!(
        (fused[0] - level).abs() < 1e-6,
        "安静段被归一化改写：{} != {}",
        fused[0],
        level
    );
    assert!((fused[2] - 1.0).abs() < 1e-6, "满量程段必须恒为 1.0");
}

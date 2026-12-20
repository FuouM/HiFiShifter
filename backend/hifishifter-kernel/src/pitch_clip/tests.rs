use super::{
    align_to_level_grid, analyze_whole_source, assemble_nonloop_pitch_from_window,
    cached_pitch_bytes, clip_pitch_cache_budget_bytes, clip_pitch_cache_entry_limit,
    clip_pitch_cache_max_entries, clip_pitch_key, compute_frame_levels, dyn_needs_level_analysis,
    dyn_panel_open_roots, global_cache, invalidate_content_token, note_content_generation,
    store_clip_pitch_cache, trim_and_resample_midi, CachedClipPitch, UNBOUNDED_ENTRY_CAPACITY,
};
use crate::state::{Clip, ClipContentIdentity};
use crate::sync::MutexExt;

fn key_clip(source_path: Option<&str>, identity: Option<ClipContentIdentity>) -> Clip {
    let mut clip: Clip = serde_json::from_value(serde_json::json!({
        "id": "clip-a",
        "track_id": "root",
        "name": "clip-a",
        "start_sec": 0.0,
        "length_sec": 4.0,
        "source_path": source_path,
    }))
    .expect("clip fixture");
    clip.content_identity = identity;
    clip
}

/// **同一个内容在任何视图里都必须算出同一个键。**
///
/// 【为什么这是本轮最核心的一条】内容键此前由调用方各自从 `Clip` 上现读
/// `source_path` / `content_id` / `source_file_fingerprint` 拼出来，而这三个字段
/// 是视图相关的：编辑器/分析视图的 `source_path` 是物化分析副本的文件路径，
/// 渲染视图的 `source_path` 是 ARA 源的 persistentID（不是路径）。于是同一份素材
/// 算出两个键，缓存只有一个槽位 —— 分析写进键 A、渲染拿键 B 去读，
/// 现场表现就是每条 Clip 每一轮 `f0=0`、参数线画好了声音不变。
#[test]
fn the_same_content_yields_one_key_from_every_view() {
    let identity = ClipContentIdentity::for_ara_source("source-1");
    // 文档视图：源是物化分析副本，几何是工程位置。
    let document = key_clip(
        Some("C:/pcm/hfs-ui-1-1-/sources/source-aaa.wav"),
        Some(identity.clone()),
    );
    // 渲染视图：同一个内容，但源字段是 ARA 的 persistentID，且几何被置成局部零点。
    let mut render = key_clip(Some("source-1"), Some(identity));
    render.start_sec = 0.0;
    render.length_sec = document.length_sec;

    let a = clip_pitch_key(&document, 5.0).expect("document key");
    let b = clip_pitch_key(&render, 5.0).expect("render key");
    assert_eq!(a.key, b.key, "同一个内容在两个视图里必须命中同一个缓存槽位");

    // 视图改得动的那些字段一个都不参与键：换路径、换指纹、换几何，键不变。
    let mut rewritten = document.clone();
    rewritten.source_path = Some("D:/elsewhere/source-bbb.wav".into());
    rewritten.source_file_fingerprint = Some(0xDEAD_BEEF);
    rewritten.source_file_mtime = Some(1);
    rewritten.source_file_size = Some(2);
    rewritten.start_sec = 12.5;
    rewritten.length_sec = 0.75;
    rewritten.playback_rate = 0.5;
    assert_eq!(
        clip_pitch_key(&rewritten, 5.0).expect("key").key,
        a.key,
        "视图可以改写路径 / 几何，但不许改写内容身份"
    );
}

/// 发布方推进代次 ⇒ 键必须变（否则"换了素材还是旧参数线"）。
#[test]
fn a_published_generation_change_changes_the_key() {
    let clip = key_clip(
        Some("s"),
        Some(ClipContentIdentity::for_ara_source("gen-a")),
    );
    let before = clip_pitch_key(&clip, 5.0).expect("before");
    note_content_generation("ara://gen-a", 1);
    let after = clip_pitch_key(&clip, 5.0).expect("after");
    assert_ne!(before.key, after.key, "内容换代必须换键");
    // 【两个视图同时变】代次住在进程级注册表里，所以渲染视图不需要"知道"这次换代
    // —— 它算的是同一个键。这正是本轮要的结构。
    let render_view = {
        let mut other = clip.clone();
        other.source_path = Some("ara://gen-a".into());
        other.start_sec = 0.0;
        other
    };
    assert_eq!(
        clip_pitch_key(&render_view, 5.0).expect("render").key,
        after.key,
        "换代之后两个视图仍然必须算出同一个键"
    );

    // 不同令牌同样是不同内容。
    let c = clip_pitch_key(
        &key_clip(
            Some("s"),
            Some(ClipContentIdentity::for_ara_source("gen-b")),
        ),
        5.0,
    )
    .expect("c");
    assert_ne!(after.key, c.key, "内容身份不同就是不同的内容");

    // 帧周期参与键：两条不同帧率的曲线不能互相冒充。
    let d = clip_pitch_key(&clip, 10.0).expect("d");
    assert_ne!(after.key, d.key, "帧周期不同必须换键");
}

/// 内容换代必须**同时**逐出旧条目 —— 否则旧结果继续占着槽位与字节预算。
#[test]
fn a_content_generation_change_evicts_the_old_entry() {
    let clip = key_clip(
        Some("s"),
        Some(ClipContentIdentity::for_ara_source("evict-a")),
    );
    let key = clip_pitch_key(&clip, 5.0).expect("key");
    store_clip_pitch_cache(CachedClipPitch {
        key: key.key.clone(),
        midi: vec![60.0; 4],
        level: vec![0.5; 4],
    });
    assert!(global_cache().lock_or_recover().contains_key(&key.key));
    invalidate_content_token("ara://evict-a");
    assert!(!global_cache().lock_or_recover().contains_key(&key.key));
}

/// 没有任何媒体引用的 clip 不产生键（它本来就是一条占位）。
#[test]
fn a_clip_without_any_media_reference_has_no_key() {
    assert!(clip_pitch_key(&key_clip(None, None), 5.0).is_none());
}

/// 发布方漏给身份时按媒体引用兜底 —— 老工程 / 外部拖入不得因此失去参数线。
#[test]
fn a_clip_without_a_published_identity_falls_back_to_its_media_reference() {
    let key = clip_pitch_key(&key_clip(Some("C:/music/a.wav"), None), 5.0).expect("key");
    let explicit = clip_pitch_key(
        &key_clip(
            Some("C:/music/a.wav"),
            Some(ClipContentIdentity::for_file("C:/music/a.wav")),
        ),
        5.0,
    )
    .expect("explicit");
    assert_eq!(key.key, explicit.key, "兜底身份必须与显式身份同构");
}

/// 0 长度的 clip 没有可分析的帧，键必须缺席（调度侧据此跳过）。
#[test]
fn a_zero_length_clip_has_no_key() {
    let mut clip = key_clip(Some("s"), Some(ClipContentIdentity::for_ara_source("s")));
    clip.length_sec = 0.0;
    assert!(clip_pitch_key(&clip, 5.0).is_none());
}

/// 真实文件按路径区分（同一路径换内容由代次回答，见上面的换代用例）。
#[test]
fn a_file_identity_is_keyed_by_path() {
    let a = ClipContentIdentity::for_file("C:/music/Vocal-1-2.wav");
    let b = ClipContentIdentity::for_file("C:/other/Vocal-1-2.wav");
    assert_ne!(a.token(), b.token(), "真实文件按完整路径区分");
}

/// Loop + 媒体时长未知 + 环绕窗口（start > end，split 产生）：
/// 不得落入"空窗口"提前返回 —— 退化为整条缓存曲线回绕，输出非空
/// 且相位与逐帧 floor_mod 参考一致。
#[test]
fn loop_wrapped_window_without_media_duration_does_not_collapse_to_empty() {
    // 环绕窗口 [3.5, 3.0)（start > end），缓存曲线 100 帧（1s @10ms）。
    let full: Vec<f32> = (0..100).map(|i| i as f32).collect();
    let out = trim_and_resample_midi(
        &full, 10.0, 3.5,  // source_start_sec（> end）
        3.0,  // source_end_sec
        1.0,  // playback_rate
        2.0,  // clip_timeline_len_sec → target = 200 帧
        true, // loop_enabled
        None, // 媒体时长未知
        false,
    );
    assert_eq!(out.len(), 200, "curve must cover the clip length");
    assert!(out.iter().any(|&v| v > 0.0), "curve must not be empty");

    // 与逐帧 floor_mod 参考对拍：idx = floor_mod(anchor + i, N)。
    let anchor = ((3.5f64 * 1000.0) / 10.0).round() as i64; // 350
    for (i, v) in out.iter().enumerate() {
        let expect = full[(anchor + i as i64).rem_euclid(100) as usize];
        assert!((v - expect).abs() < 1e-6, "frame {i}: {v} != {expect}");
    }
}

/// Loop + 已知媒体时长：逐帧 floor_mod(anchor ± round(i·rate), N)
/// 映射正确（正放），且长度等于 clip 时间线帧数。
#[test]
fn loop_with_media_duration_maps_per_frame_floor_mod() {
    // 媒体 1s（100 帧 @10ms），锚点 -0.25s（负值环绕到尾部一侧）。
    let full: Vec<f32> = (0..100).map(|i| (i * 7) as f32 % 13.0).collect();
    let out = trim_and_resample_midi(&full, 10.0, -0.25, 1.0, 1.0, 1.5, true, Some(1.0), false);
    assert_eq!(out.len(), 150);
    let anchor = ((-0.25f64 * 1000.0) / 10.0).round() as i64; // -25
    for (i, v) in out.iter().enumerate() {
        let idx = (anchor + i as i64).rem_euclid(100);
        assert!((v - full[idx as usize]).abs() < 1e-6, "frame {i}");
    }
}

/// ★ 时间栅格不得有累积漂移（"检测值比真实值左偏 0.07 s"的回归）。
///
/// 故障形态：若把 hop 先取整再累加（`round(220.5) = 221`），每帧多走 0.5
/// 样本 → 2.27 ms/s 的累积漂移：30 s 处已偏 68 ms、31 s 处偏 70 ms，
/// 与真实音频逐帧错位，且误差随时间**线性增长**（越长的素材越明显）。
///
/// 判据：把一个短脉冲放在已知的时间位置，检测到的能量峰值必须落在对应
/// 的帧上（±1 帧容差），而不是随位置越远偏得越多。
#[test]
fn frame_levels_time_grid_has_no_cumulative_drift() {
    let sr = 44_100u32;
    let fp = 5.0f64;
    let total_sec = 40.0;
    let n = (total_sec * sr as f64) as usize;
    let mut mono = vec![0.0f32; n];

    // 在 5 s / 20 s / 35 s 三处各放一个 10 ms 的满量程脉冲。
    let pulses = [5.0f64, 20.0, 35.0];
    for &t in &pulses {
        let start = (t * sr as f64) as usize;
        for s in &mut mono[start..start + 441] {
            *s = 1.0;
        }
    }

    let levels = compute_frame_levels(&mono, sr, fp);
    let expect_frames = (total_sec * 1000.0 / fp) as usize;
    assert_eq!(levels.len(), expect_frames, "帧数应等于时长/帧周期");

    let mut offsets: Vec<f64> = Vec::new();
    for &t in &pulses {
        let expect = t * 1000.0 / fp; // 例：5 s → 帧 1000
                                      // 电平重心（在期望帧附近的窗口内按电平加权）。
                                      //
                                      // 不能用"取最大值的那一帧"：20 ms 的窗比 5 ms 的帧宽，脉冲会在
                                      // 相邻若干帧上形成平顶，argmax 只能反映遍历顺序，不能反映栅格。
                                      // 重心是对称窗口下的无偏估计，且**若栅格有累积漂移，重心偏移会
                                      // 随 t 线性增长** —— 这正是要钉住的性质。
        let lo = ((expect - 8.0).max(0.0)) as usize;
        let hi = ((expect + 8.0) as usize).min(levels.len() - 1);
        let mut wsum = 0.0f64;
        let mut wacc = 0.0f64;
        for i in lo..=hi {
            let w = levels[i] as f64;
            wsum += w;
            wacc += w * i as f64;
        }
        assert!(wsum > 0.0, "{t}s 处未检测到能量");
        let centroid = wacc / wsum;
        let offset = centroid - expect;
        offsets.push(offset);
        // 该帧附近必须接近满量程（脉冲未落进窗缝）。
        let peak = levels[lo..=hi].iter().cloned().fold(0.0f32, f32::max);
        assert!(peak > 0.9, "{t}s 处脉冲被摊薄：{peak}");
    }

    // 判据：三个相距很远的时间点上，重心偏移必须**彼此一致**。
    // 有累积漂移时（旧实现 2.27 ms/s），5 s 与 35 s 的偏移会相差约
    // 30 s × 2.27 ms/s / 5 ms ≈ 13.6 帧 —— 远超下面的容差。
    let min_off = offsets.iter().cloned().fold(f64::MAX, f64::min);
    let max_off = offsets.iter().cloned().fold(f64::MIN, f64::max);
    assert!(
        max_off - min_off <= 1.0,
        "栅格存在累积漂移：各处重心偏移不一致 {:?}（极差 {} 帧）",
        offsets,
        max_off - min_off
    );
    // 且偏移本身是常数级的（帧中心的半帧语义），不是随距离增长的量。
    assert!(
        min_off.abs() <= 2.0 && max_off.abs() <= 2.0,
        "重心偏移过大：{:?}",
        offsets
    );
}

/// ★ 电平口径是**峰值**且锚点为满量程（0 dBFS = 1.0）。
///
/// 与波形显示（`max|x|` 包络）同口径，虚线基线才贴着未编辑的波形走。
/// RMS 口径会让同样的信号只得到 1/√2 ≈ 0.707 —— 虚线与波形永远差 3 dB。
#[test]
fn frame_levels_are_full_scale_peak() {
    let sr = 48_000u32;
    let fp = 5.0f64;
    // 稳态满量程正弦（±1）→ 峰值口径应读到 1.0，而非 RMS 的 0.707。
    let n = 4800; // 0.1 s
    let mono: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * 440.0 * i as f64 / sr as f64).sin() as f32)
        .collect();
    let levels = compute_frame_levels(&mono, sr, fp);
    assert!(!levels.is_empty());
    // 末尾帧窗口收缩，取中间帧判定。
    let mid = levels.len() / 2;
    assert!(
        (levels[mid] - 1.0).abs() < 0.02,
        "满量程正弦的峰值电平应≈1.0，实测 {}（RMS 口径会得到 0.707）",
        levels[mid]
    );

    // 半幅（−6 dB）正弦 → 0.5。
    let half: Vec<f32> = mono.iter().map(|v| v * 0.5).collect();
    let levels = compute_frame_levels(&half, sr, fp);
    let mid = levels.len() / 2;
    assert!(
        (levels[mid] - 0.5).abs() < 0.02,
        "半幅应≈0.5，实测 {}",
        levels[mid]
    );

    // 静音 → 0。
    let silence = vec![0.0f32; n];
    let levels = compute_frame_levels(&silence, sr, fp);
    assert!(levels.iter().all(|&v| v == 0.0));
}

/// 窗口终点越过缓存末端（编辑器允许把 Clip 延伸出媒体之外）时不得越界。
///
/// 这是 DYN 原声电平曲线路径上真实发生过的崩溃：`win_end_frame` 只按窗口
/// 秒数计算，一旦它大于曲线长度，`full[idx]` 就越界 panic（release 下
/// `panic = "abort"`，表现为整个应用崩溃）。越界部分必须是静音（0）。
#[test]
fn window_end_beyond_curve_length_is_silence_not_panic() {
    // 曲线 400 帧（4s @10ms），窗口取到 5.2s → 越界 120 帧。
    let full: Vec<f32> = vec![1.0f32; 400];
    let out = assemble_nonloop_pitch_from_window(&full, 10.0, 0.0, 5.2, 1.0, 600);
    assert_eq!(out.len(), 600);
    for (i, v) in out.iter().enumerate() {
        if i < 400 {
            assert!((v - 1.0).abs() < 1e-6, "帧 {i} 应在媒体域内");
        } else {
            assert_eq!(*v, 0.0, "帧 {i} 越界应为静音");
        }
    }
}

/// 窗口终点甚至早于曲线末端时，也不得读取到窗口之外的部分。
#[test]
fn window_end_clamps_to_curve_length_when_window_is_shorter() {
    let full: Vec<f32> = vec![2.0f32; 400];
    let out = assemble_nonloop_pitch_from_window(&full, 10.0, 0.0, 1.0, 1.0, 200);
    assert_eq!(out.len(), 200);
    // 窗口 1s = 100 帧，其后应为静音。
    for (i, v) in out.iter().enumerate() {
        let expected = if i < 100 { 2.0 } else { 0.0 };
        assert!((v - expected).abs() < 1e-6, "帧 {i}");
    }
}

/// **emit 的曲线必须与 `pv.orig` 的逐帧点映射一致。**
///
/// 回归护栏：`trim_and_resample_midi` 在 rate≈1 时曾按 `round(se/fp)` 切右端，
/// 得到 `target_frames ± 1` 帧的切片，随后 `resample_curve_linear` 把**整条
/// 曲线**线性缩放一帧 —— 曲线相对 `pv.orig`（`assemble_nonloop_pitch_from_window`
/// 的逐帧点映射）沿 Clip 逐渐漂移，越到末尾偏得越多。放大到 0.5 s 视口时是
/// 肉眼可见的 8~10 px 错位，用户只会怀疑自己操作错了。
///
/// 覆盖 0 ~ 4.9 ms 的亚帧相位 × 多种非整帧长度：约有四分之一的组合在修复前
/// 会差一帧，因此这组用例不是"看起来严格"，而是真的能抓住回归。
#[test]
fn rate_one_slice_matches_the_point_mapping_of_pv_orig() {
    let fp = 5.0f64;
    // 斜坡曲线：任何平移 / 缩放都会改变取值，逐帧相等才有意义。
    let full: Vec<f32> = (0..4000).map(|i| 40.0 + (i as f32) * 0.01).collect();
    let lengths_ms = [102.0f64, 250.0, 500.0, 1007.0, 1234.5, 2000.0];
    let mut checked = 0usize;
    for phase_idx in 0..50 {
        let phase_ms = phase_idx as f64 / 10.0;
        let start_sec = 1.0 + phase_ms / 1000.0;
        for len_ms in lengths_ms {
            let len_sec = len_ms / 1000.0;
            let target_frames = ((len_sec * 1000.0) / fp).round().max(1.0) as usize;
            let emitted = trim_and_resample_midi(
                &full,
                fp,
                start_sec,
                start_sec + len_sec,
                1.0,
                len_sec,
                false,
                None,
                false,
            );
            assert_eq!(
                emitted.len(),
                target_frames,
                "phase={phase_ms}ms len={len_ms}ms: 输出帧数必须等于时间线帧数"
            );
            let composite = assemble_nonloop_pitch_from_window(
                &full,
                fp,
                start_sec,
                start_sec + len_sec,
                1.0,
                target_frames,
            );
            assert_eq!(
                emitted, composite,
                "phase={phase_ms}ms len={len_ms}ms: emit 与 pv.orig 的点映射不一致"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 300);
}

/// **根不变量：Clip 源音高曲线与 `pv.orig` 在同一条 Clip 上逐帧相等。**
///
/// 上面那条钉的是共享原语，这条钉的是真正的两个消费者：
/// - `emit_clip_pitch_data_for_clip` → `trim_and_resample_midi`；
/// - `assemble_pitch_orig_from_cache` → `assemble_nonloop_pitch_from_window`。
///
/// 参数编辑器里两条线画在同一个工程帧网格上，所以"逐帧相等"就等于"逐像素重合"。
#[test]
fn emitted_clip_curve_matches_the_composite_baseline() {
    use crate::pitch_analysis::schedule::assemble_pitch_orig_from_cache;

    let fp = 5.0f64;
    let full: Vec<f32> = (0..4000).map(|i| 40.0 + (i as f32) * 0.01).collect();

    let mut tl = crate::state::TimelineState::default();
    tl.project_sec = 10.0;
    let root = tl.add_track(Some("root".to_string()), None, None);

    // 1.0005 s（亚帧相位 0.5 ms）+ 0.102 s（非整帧长度）——修复前这一组会
    // 切出 21 帧再压回 20 帧，整条曲线被缩放 1 帧。
    let mut clip: crate::state::Clip = serde_json::from_value(serde_json::json!({
        "id": "clip-emit-vs-composite",
        "track_id": root,
        "name": "clip-emit-vs-composite",
        "start_sec": 1.0005,
        "length_sec": 0.102,
        "source_path": "D:/virtual/emit-vs-composite.wav",
    }))
    .expect("clip fixture");
    clip.source_start_sec = 1.0;
    clip.source_end_sec = 3.0;
    tl.clips.push(clip.clone());

    let key = clip_pitch_key(&clip, fp).expect("pitch key").key;
    store_clip_pitch_cache(CachedClipPitch {
        key,
        midi: full.clone(),
        level: Vec::new(),
    });

    let (composite, _, _) = assemble_pitch_orig_from_cache(&tl, &root).expect("composite");
    let emitted = trim_and_resample_midi(&full, fp, 1.0, 3.0, 1.0, 0.102, false, None, false);
    let start_frame = ((1.0005f64 * 1000.0) / fp).round() as usize;
    assert_eq!(start_frame, 200);
    assert_eq!(emitted.len(), 20);
    assert_eq!(
        &composite[start_frame..start_frame + emitted.len()],
        &emitted[..],
        "Clip 源音高曲线与 pv.orig 在同一 Clip 上必须逐帧相等"
    );
}

/// 动态（DYN）的电平分析**不得**依赖 `compose_enabled`。
///
/// 回归护栏：动态是混音级参数，与"是否启用合成"无关。此前把分析挂在
/// pitch 的调度条件上（受 compose 门控），导致未开启合成的轨道永远拿不到
/// 原声电平 —— 虚线基线与 dB 波形都是空的。
#[test]
fn dyn_level_analysis_is_independent_of_compose_enabled() {
    use crate::renderer::common_params::DYN_PARAM_ID;

    let mut tl = crate::state::TimelineState::default();
    let root_id = tl.add_track(Some("root".to_string()), None, None);
    // 明确关闭合成：这条断言就是本测试的全部意义。
    if let Some(t) = tl.tracks.iter_mut().find(|t| t.id == root_id) {
        t.compose_enabled = false;
    }

    let mut entry = crate::state::TrackParamsState::default();

    // 1) 还没画任何 dyn 线、面板也没打开 → 不需要分析。
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "无曲线且面板未打开时不应触发分析"
    );

    // 2) 用户画了真实目标值 → 需要分析（即便 compose 关闭）。
    entry
        .extra_curves
        .insert(DYN_PARAM_ID.to_string(), vec![1.0f32, 0.5, 2.0]);
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        dyn_needs_level_analysis(&tl, "root"),
        "compose 关闭但用户画了 dyn 时仍必须分析"
    );

    // 3) 只有哨兵帧（−1 = 沿用原声）且面板没打开 → 不需要分析
    //    （用户既没画过线，也没在看这个面板）。
    let sentinel_only = crate::renderer::common_params::DYN_FOLLOW_ORIG;
    entry
        .extra_curves
        .insert(DYN_PARAM_ID.to_string(), vec![sentinel_only; 8]);
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "只有哨兵帧且面板未打开时不必分析"
    );

    // 4) 面板打开（前端登记）→ 必须分析，哪怕一个点都还没画。
    //    这是虚线基线与 dB 波形能在切到动态面板后立刻显示的前提。
    {
        let mut roots = dyn_panel_open_roots().lock_or_recover();
        roots.insert("root".to_string());
    }
    assert!(
        dyn_needs_level_analysis(&tl, "root"),
        "面板已打开时必须分析，否则基线/波形永远是空的"
    );
    // 清理，避免污染同进程内的其它测试。
    {
        let mut roots = dyn_panel_open_roots().lock_or_recover();
        roots.remove("root");
    }
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "面板关闭后应停止分析"
    );
}

// ── Phase 3：结果缓存的字节预算 / 容量接线 ─────────────────────────────

/// 条目权重必须同时计入音高与电平两份曲线 —— 只算一份会让字节预算低估一半，
/// 长素材下预算形同虚设。
#[test]
fn cache_entry_weight_counts_both_curves() {
    let entry = CachedClipPitch {
        key: "abcdefgh".to_string(),
        midi: vec![0.0; 100],
        level: vec![0.0; 50],
    };
    assert_eq!(cached_pitch_bytes(&entry), (150 * 4) + 8);
}

/// 字节预算必须是一个有限的、远小于 PCM 预算的值 —— 无限预算等于没有预算，
/// 而接近 PCM 预算又会让音高曲线挤掉真正的大头（渲染 PCM）。
#[test]
fn cache_budget_is_bounded_and_below_the_pcm_budget() {
    let pitch_budget = clip_pitch_cache_budget_bytes();
    let pcm_budget = crate::byte_budget_cache::env_cache_budget_bytes();
    assert!(pitch_budget >= 1024 * 1024, "budget unexpectedly tiny");
    assert!(
        pitch_budget < pcm_budget / 2,
        "pitch budget {pitch_budget} should be a small fraction of the PCM budget {pcm_budget}"
    );
}

/// `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES=0` 的语义是"不限条目数"，对外
/// 汇报应体现为 `None` 而不是一个巨大的魔数。
#[test]
fn entry_limit_reports_none_for_the_unbounded_sentinel() {
    match clip_pitch_cache_entry_limit() {
        Some(cap) => assert!(cap < UNBOUNDED_ENTRY_CAPACITY),
        None => assert!(clip_pitch_cache_max_entries() >= UNBOUNDED_ENTRY_CAPACITY),
    }
}

/// 缓存实例必须真的带上字节预算（而不是一个无穷大值）。
#[test]
fn global_cache_is_wired_to_a_byte_budget() {
    let cache = global_cache().lock_or_recover();
    assert_eq!(cache.budget_bytes(), clip_pitch_cache_budget_bytes());
}

/// 逃生阀覆盖：`HIFISHIFTER_PITCH_CHUNK_SEC=0` 会切到一次性整份路径
/// （`analyze_whole_source`）。该分支默认不被任何测试执行 —— 一旦腐化，只有
/// 用户手动改环境变量才会暴露，因此这里用一个真实 WAV 走通它。
#[test]
fn whole_source_fallback_analyses_a_real_wav() {
    let sr = 44_100u32;
    let dir = std::env::temp_dir().join(format!("hifi-whole-src-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("tone.wav");

    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    {
        let mut writer = hound::WavWriter::create(&path, spec).expect("create wav");
        // 0.5 s 440 Hz 正弦，左右相同。
        for i in 0..(sr as usize / 2) {
            let t = i as f32 / sr as f32;
            let v = (0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin() * i16::MAX as f32) as i16;
            writer.write_sample(v).expect("write L");
            writer.write_sample(v).expect("write R");
        }
        writer.finalize().expect("finalize wav");
    }

    let (f0, level) =
        analyze_whole_source(&path, sr, 5.0, false).expect("whole-source analysis failed");
    // want_pitch=false 时不应触碰检测器（FCPE 缺失的环境下也要能跑）。
    assert!(f0.is_empty(), "want_pitch=false must not run the detector");
    // 0.5 s @ 5 ms 帧 → 100 帧。
    assert_eq!(level.len(), 100, "unexpected level frame count");
    // 满量程 0.5 的正弦：峰值电平应落在 0.5 附近。
    let peak = level.iter().copied().fold(0.0f32, f32::max);
    assert!(
        (peak - 0.5).abs() < 0.05,
        "peak level {peak} is not near the expected 0.5"
    );

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
}

/// **f0 与电平必须落在同一个帧网格上。**
///
/// 【为什么这条必须存在】现场日志里 `analysis done, has_data=true, f0_frames=66479,
/// level_frames=66480` —— 同一次分析的两个产物差一帧。而下游（trim/resample、组装、
/// 导出）一律假定它们逐帧对齐：差一帧的表现是同一片段上两条曲线整体错位一格，
/// 且没有任何报错。
#[test]
fn the_f0_grid_is_aligned_to_the_level_grid() {
    // 短一帧：补 0（= 这一帧没有 F0）。
    let mut midi = vec![60.0_f32; 9];
    assert_eq!(align_to_level_grid(&mut midi, 10), Some((9, 10)));
    assert_eq!(midi.len(), 10);
    assert_eq!(
        midi[9], 0.0,
        "补齐的帧必须是 0，不能复制末值（那是编造的音高）"
    );
    assert!(
        midi[..9].iter().all(|value| *value == 60.0),
        "已有帧不得被改写"
    );

    // 长一帧：截断。
    let mut midi = vec![60.0_f32; 11];
    assert_eq!(align_to_level_grid(&mut midi, 10), Some((11, 10)));
    assert_eq!(midi.len(), 10);

    // 本来就对齐 / 没有 f0 ⇒ 一个字段都不动。
    let mut midi = vec![60.0_f32; 10];
    assert_eq!(align_to_level_grid(&mut midi, 10), None);
    let mut empty: Vec<f32> = Vec::new();
    assert_eq!(align_to_level_grid(&mut empty, 10), None);
    assert!(empty.is_empty(), "没有 f0 时不得凭空造一条全零曲线");
}

/// **电平的帧数由样本数与帧周期定义**（与 `frame_grid` 同一口径）。
///
/// 【为什么钉它】对齐以电平为准，所以电平的帧数必须是"可验算"的那一个。
#[test]
fn the_level_grid_follows_the_sample_count() {
    // 44.1 kHz + 5 ms ⇒ 每帧 220.5 样本；1 s = 44100 样本 ⇒ ceil(200) = 200 帧。
    let mono = vec![0.1_f32; 44_100];
    let levels = compute_frame_levels(&mono, 44_100, 5.0);
    assert_eq!(levels.len(), 200);
    // 再加 1 个样本 ⇒ 201 帧：多出来的那个样本落在第 201 帧的窗口里。
    // （"不足一帧的尾巴被最后一帧覆盖"只发生在**同一帧内**；跨过帧边界就必须多一帧，
    // 否则最后那点音频会被静默丢掉。）
    let mono = vec![0.1_f32; 44_101];
    assert_eq!(compute_frame_levels(&mono, 44_100, 5.0).len(), 201);
}

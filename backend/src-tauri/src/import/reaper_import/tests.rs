use super::*;
use crate::reaper_parser::ReaperSource;
use crate::reaper_parser::ReaperStretchMarker;

// ─── 包络适配测试辅助（自编简洁数值，不引用真实工程样例） ───

fn wave_source(path: &str) -> ReaperSource {
    let mut src = ReaperSource::new();
    src.source_type = "WAVE".to_string();
    src.file_path = path.to_string();
    src
}

fn audio_item(position: f64, length: f64) -> ReaperItem {
    let mut item = ReaperItem {
        position,
        length,
        has_loop_token: true,
        is_loop: false,
        ..ReaperItem::default()
    };
    item.default_take.source = Some(wave_source("C:/missing/vocal.wav"));
    item
}

fn env(env_type: &str, points: Vec<(f64, f64)>) -> ReaperEnvelope {
    ReaperEnvelope {
        env_type: env_type.to_string(),
        act: vec![1, -1],
        points: points.into_iter().map(|(p, v)| vec![p, v, 0.0]).collect(),
        ..ReaperEnvelope::default()
    }
}

fn run_process_item(
    item: &ReaperItem,
) -> (
    Vec<Clip>,
    Vec<PitchFrameAccumulator>,
    CurveAccum,
    Vec<String>,
) {
    let mut clips = Vec::new();
    let mut skipped = Vec::new();
    let mut pitch = Vec::new();
    let mut curves: CurveAccum = BTreeMap::new();
    let mut groups = HashMap::new();
    process_item(
        item,
        "track_1",
        None,
        0.0,
        &mut clips,
        &mut skipped,
        &mut pitch,
        &mut curves,
        120.0,
        &mut groups,
    );
    (clips, pitch, curves, skipped)
}

fn curve_value_at(curves: &CurveAccum, key: &str, frame: usize) -> f64 {
    curves
        .get(key)
        .and_then(|slots| slots.get(frame))
        .filter(|slot| slot.weight > 0.0)
        .map(|slot| slot.sum / slot.weight)
        .unwrap_or(f64::NAN)
}

#[test]
fn loop_source_window_extends_to_media_end() {
    // 这些用例的 take 速率是 1.0（`ReaperTake::default()`），所以"消耗量"
    // 直接由 item 长度表达 —— 与旧 API 的 `consumed_sec` 参数一一对应。
    // 正向 LOOP：窗口 = [SOFFS, 媒体末尾]，不被 LENGTH 钳制。
    let take = ReaperTake {
        s_offs: 1.0,
        ..ReaperTake::default()
    };
    let window = |item_length: f64, media: Option<f64>, reversed: bool, is_loop: bool| {
        let window = take_geometry(&take, item_length, media, reversed, is_loop)
            .forward_source_window()
            .expect("the fixture always has a direction");
        (window.start(), window.end())
    };

    let (start, end) = window(10.0, Some(4.0), false, true);
    assert!((start - 1.0).abs() < 1e-9);
    assert!((end - 4.0).abs() < 1e-9);

    // 非 LOOP：窗口被消耗量钳制。
    let (start2, end2) = window(1.5, Some(4.0), false, false);
    assert!((end2 - start2 - 1.5).abs() < 1e-9);

    // 反向 LOOP：窗口 = [区间起点, 锚点]，锚点 = max_bound − SOFFS。
    let (start3, end3) = window(10.0, Some(4.0), true, true);
    assert!(start3.abs() < 1e-9);
    assert!((end3 - 3.0).abs() < 1e-9);
}

#[test]
fn chanmode_import_maps_standard_and_degrades_multichannel() {
    // 标准五模式：default_take 携带 item 级 CHANMODE（解析器约定），
    // 显式 take 携带 <TAKE> 级 CHANMODE —— build_audio_clip_take 均取
    // `take.chan_mode` 映射。
    let mut item = ReaperItem::default();
    item.default_take.source = Some(wave_source("C:/missing/vocal.wav"));
    item.default_take.chan_mode = 3; // Mono (left)
    let (clips, _, _, _) = run_process_item(&item);
    assert_eq!(clips[0].channel_mode, 3);

    // 显式 take 自带 CHANMODE 1（swap）。
    let mut item2 = ReaperItem::default();
    item2.default_take.source = Some(wave_source("C:/missing/a.wav"));
    let mut explicit = ReaperTake::default();
    explicit.source = Some(wave_source("C:/missing/b.wav"));
    explicit.chan_mode = 1;
    item2.takes.push(explicit);
    let (clips2, _, _, _) = run_process_item(&item2);
    // 活跃 take 选择：default 有 source → idx 0。
    assert_eq!(clips2[0].channel_mode, 0);
    // inactive take 保留自身模式。
    assert_eq!(clips2[0].takes[1].channel_mode, 1);

    // ≥5 的多声道 mono 编码降级为 MonoMix（2）。
    let mut item3 = ReaperItem::default();
    item3.default_take.source = Some(wave_source("C:/missing/vocal.wav"));
    item3.default_take.chan_mode = 5;
    let (clips3, _, _, _) = run_process_item(&item3);
    assert_eq!(clips3[0].channel_mode, 2);
}

#[test]
fn chanmode_export_writes_raw_value() {
    use hifishifter_kernel::channel_mode::TakeChannelMode;
    for raw in 0..=4i32 {
        assert_eq!(TakeChannelMode::to_reaper_chanmode(raw), raw);
    }
}

#[test]
fn reaper_take_volume_reads_explicit_takevolpan_layout() {
    let mut item = ReaperItem::default();
    // 显式 take 的 TAKEVOLPAN：<pan> <volume> <pan law> → volume = [1]。
    let explicit = ReaperTake {
        vol_pan: vec![0.0, 1.25, -1.0],
        ..ReaperTake::default()
    };
    item.takes.push(explicit);
    assert!((reaper_take_volume(&item.takes[0].vol_pan, true) - 1.25).abs() < 1e-9);
    assert!((take_linear_gain(&item, &item.takes[0], false) - 1.25).abs() < 1e-9);

    // Item 默认 take 的 VOLPAN：<trim> <pan> <volume> <pan law> → volume = [2]。
    let mut item2 = ReaperItem::default();
    item2.default_take.vol_pan = vec![1.0, 0.0, 0.8, -1.0];
    assert!((reaper_take_volume(&item2.default_take.vol_pan, false) - 0.8).abs() < 1e-9);
    assert!((take_linear_gain(&item2, &item2.default_take, false) - 0.8).abs() < 1e-9);
}

#[test]
fn take_linear_gain_and_item_trim_are_layered() {
    // REAPER 可听增益 = item trim（VOLPAN[0]）× take volume（VOLPAN[2]），
    // 但新模型里两者**分层承载**：trim 进 item 层（`Clip::clip_gain`），
    // take volume 进 take 层。`take_linear_gain` 只负责后者 —— 它若再乘一次
    // trim，导入后的可听增益就会被平方（旧断言正是按单层模型写的）。
    let mut item = ReaperItem::default();
    item.default_take.vol_pan = vec![0.5, 0.0, 1.0, -1.0]; // trim -6dB，take 0dB
    assert!((take_linear_gain(&item, &item.default_take, false) - 1.0).abs() < 1e-9);
    assert!((item_trim_gain(&item) - 0.5).abs() < 1e-9);

    // 提升：trim 与 volume 都 >1（+6dB × +6dB = +12dB，分两层）。
    let mut boost = ReaperItem::default();
    boost.default_take.vol_pan = vec![2.0, 0.0, 2.0, -1.0];
    assert!((take_linear_gain(&boost, &boost.default_take, false) - 2.0).abs() < 1e-9);
    assert!((item_trim_gain(&boost) - 2.0).abs() < 1e-9);

    // 负 volume（REAPER 反相）：响度取绝对值保留。
    let mut inverted = ReaperItem::default();
    inverted.default_take.vol_pan = vec![1.0, 0.0, -0.8, -1.0];
    assert!((take_linear_gain(&inverted, &inverted.default_take, false) - -0.8).abs() < 1e-9);
    assert!(
        (convert_volume(take_linear_gain(&inverted, &inverted.default_take, false)) - 0.8).abs()
            < 1e-6
    );

    // 显式 take 音量写 0 时回退主 take 音量（多 take 兼容）。
    let mut multi = ReaperItem::default();
    multi.default_take.vol_pan = vec![1.0, 0.0, 0.9, -1.0];
    multi.takes.push(ReaperTake {
        vol_pan: vec![0.0, 0.0, -1.0],
        ..ReaperTake::default()
    });
    assert!((take_linear_gain(&multi, &multi.takes[0], false) - 0.9).abs() < 1e-9);

    // 显式 take 的 TAKEVOLPAN 音量照常返回；item trim 由 item 层单独承载。
    let mut explicit_trim = ReaperItem::default();
    explicit_trim.default_take.vol_pan = vec![0.5, 0.0, 1.0, -1.0];
    explicit_trim.takes.push(ReaperTake {
        vol_pan: vec![0.0, 1.5, -1.0],
        ..ReaperTake::default()
    });
    assert!(
        (take_linear_gain(&explicit_trim, &explicit_trim.takes[0], false) - 1.5).abs() < 1e-9,
        "explicit take gain is take-layer only; trim rides on clip_gain"
    );
    assert!((item_trim_gain(&explicit_trim) - 0.5).abs() < 1e-9);
}

/// **REAPER 的 +24 dB 必须被如实导入**，而不是被压到 +12。
///
/// 【为什么这条是回归】`convert_volume` 的上界此前是 4.0（+12 dB），而它自己的
/// 注释已经写明"item trim 与 take volume 相乘后最高可达 +24 dB（16x）" ——
/// 注释承认的上界与钳制不一致，于是 REAPER 工程里一切超过 +12 dB 的 item
/// 在导入后都被静默压小 12 dB（听感上"导入之后变小声了"，且没有任何提示）。
#[test]
fn convert_volume_keeps_the_full_reaper_boost_range() {
    assert!((convert_volume(16.0) - 16.0).abs() < 1e-6);
    assert!((convert_volume(8.0) - 8.0).abs() < 1e-6);
    // 超出 REAPER 自己的上限（trim x take 可能超过 16）才截断。
    assert!((convert_volume(64.0) - 16.0).abs() < 1e-6);
}

#[test]
fn convert_volume_keeps_boost_and_inverts_phase_to_amplitude() {
    // HiFiShifter 增益范围 [0, 4]：0 dB → 1.0、+6 dB → 2.0 原样保留；
    // 负值（REAPER 相位反转）取绝对值保留响度；超出 +12 dB（4×）截断。
    assert!((convert_volume(1.0) - 1.0).abs() < 1e-6);
    assert!((convert_volume(0.5) - 0.5).abs() < 1e-6);
    assert!((convert_volume(2.0) - 2.0).abs() < 1e-6);
    assert!((convert_volume(-0.8) - 0.8).abs() < 1e-6);
    assert!((convert_volume(16.0) - 16.0).abs() < 1e-6);
    assert!((convert_volume(0.0) - 0.0).abs() < 1e-6);
}

#[test]
fn loop_window_falls_back_to_consumed_when_duration_unknown() {
    let take = ReaperTake {
        s_offs: 2.0,
        ..ReaperTake::default()
    };
    let window = take_geometry(&take, 3.0, None, false, true)
        .forward_source_window()
        .expect("forward takes need no axis");
    let (start, end) = (window.start(), window.end());
    assert!((start - 2.0).abs() < 1e-9);
    assert!((end - 5.0).abs() < 1e-9);
}

#[test]
fn multi_take_item_imports_all_takes_and_active_selection() {
    let mut item = ReaperItem {
        position: 0.0,
        length: 1.0,
        has_loop_token: true,
        is_loop: false,
        default_take: ReaperTake {
            name: "Default".to_string(),
            s_offs: 0.0,
            source: None,
            ..ReaperTake::default()
        },
        ..ReaperItem::default()
    };
    fn wave_source(path: &str) -> ReaperSource {
        let mut src = ReaperSource::new();
        src.source_type = "WAVE".to_string();
        src.file_path = path.to_string();
        src
    }
    item.default_take.source = Some(wave_source("C:/missing/default.wav"));

    let alt = ReaperTake {
        selected: true,
        name: "Alt".to_string(),
        s_offs: 2.0,
        source: Some(wave_source("C:/missing/alt.wav")),
        ..ReaperTake::default()
    };
    item.takes.push(alt.clone());

    let mut clips = Vec::new();
    let mut skipped = Vec::new();
    let mut pitch = Vec::new();
    let mut groups = HashMap::new();
    process_item(
        &item,
        "track_1",
        None,
        0.0,
        &mut clips,
        &mut skipped,
        &mut pitch,
        &mut BTreeMap::new(),
        120.0,
        &mut groups,
    );

    assert_eq!(clips.len(), 1, "one item -> one clip");
    let clip = &clips[0];
    assert_eq!(clip.takes.len(), 2, "default + explicit take");
    assert_eq!(clip.takes[1].id, clip.active_take_id.as_deref().unwrap());
    assert_eq!(clip.takes[1].name, "Alt");
    assert_eq!(clip.takes[1].source_start_sec, 2.0);
    assert!(!skipped.is_empty(), "missing sources are reported");
}

#[test]
fn stretch_marker_item_splits_with_leading_segment_at_base_rate() {
    let mut item = ReaperItem {
        position: 10.0,
        length: 53.18616059322192,
        has_loop_token: true,
        is_loop: true,
        default_take: ReaperTake {
            name: "Vocal-5-1.wav".to_string(),
            s_offs: 0.0,
            source: {
                let mut src = ReaperSource::new();
                src.source_type = "WAVE".to_string();
                src.file_path = "C:/missing/Vocal-5-1.wav".to_string();
                Some(src)
            },
            ..ReaperTake::default()
        },
        ..ReaperItem::default()
    };
    for (offset, position, vc) in [
        (2.05, 2.05, 0.502487562),
        (2.971878688, 3.902976163, 0.0),
        (8.142757375, 6.240799448, 0.509465607),
        (10.770669133, 10.578918316, 0.0),
        (28.138154992, 31.798583333, 0.0),
    ] {
        item.stretch_markers.push(ReaperStretchMarker {
            offset,
            position,
            velocity_change: vc,
        });
    }

    let mut clips = Vec::new();
    let mut skipped = Vec::new();
    let mut pitch = Vec::new();
    let mut groups = HashMap::new();
    process_item(
        &item,
        "track_1",
        None,
        0.0,
        &mut clips,
        &mut skipped,
        &mut pitch,
        &mut BTreeMap::new(),
        120.0,
        &mut groups,
    );

    assert_eq!(clips.len(), 6, "前导段 + 4 个标记段 + 尾段");

    // 前导段：落在 item 起点，基准速率，源从 SOFFS 起；
    // 源终点 = 首标记源位置 + 0.05s 段间重叠。
    let lead = &clips[0];
    assert!((lead.start_sec - 10.0).abs() < 1e-9);
    assert!((lead.playback_rate - 1.0).abs() < 1e-6);
    assert!((lead.source_start_sec - 0.0).abs() < 1e-9);
    assert!((lead.source_end_sec - 2.10).abs() < 1e-6);

    // 首个标记段：速率 = Δ源/Δtake媒体 ≈ 2.01，源窗口覆盖标记锚点区间。
    let second = &clips[1];
    let expected_rate = (3.902_976_3 - 2.05) / (2.971_878_8 - 2.05);
    assert!((second.playback_rate - expected_rate).abs() < 1e-6);
    assert!(
        second.source_start_sec < 2.05 && second.source_end_sec > 3.902976163,
        "源窗口必须锚定标记的绝对源位置（允许段间重叠外扩）"
    );

    // 中间段抽查：压缩段速率 < 1。
    let compressed = &clips[2];
    assert!(
        (compressed.playback_rate - (6.240_799_4 - 3.902_976_3) / (8.142_757 - 2.971_878_8)).abs()
            < 1e-6
    );

    // 尾段：基准速率外推，且 clips 链一直铺到 item 末端
    //（旧实现丢失末标记之后的 25s）。
    let tail = clips.last().unwrap();
    assert!((tail.playback_rate - 1.0).abs() < 1e-6);
    let tail_end = tail.start_sec + tail.length_sec;
    assert!((tail_end - (10.0 + 53.18616059322192)).abs() < 1e-9);

    // 段间时间线连续（重叠只发生在相邻段的共享边界上）。
    for pair in clips.windows(2) {
        let prev_end = pair[0].start_sec + pair[0].length_sec;
        assert!(
            (pair[1].start_sec - prev_end).abs() < pair[1].length_sec.max(0.05) + 1e-6,
            "相邻段起点应落在前段范围内"
        );
    }
}

// ─── Take 包络 → HiFiShifter 参数线 ───

#[test]
fn take_pitch_envelope_samples_in_u_domain_scaled_by_play_rate() {
    // item length 4s、take rate 0.5 → u 域 0..2。
    // PITCHENV: (u=0, +1) (u=2, −1) → t=0 → +1、t=2s → 0、t=4s → −1
    //（u→t 斜率 = 1/rate；旧实现把包络坐标直接当 timeline 时间会挤在
    // 前 2s 内）。
    let mut item = audio_item(0.0, 4.0);
    item.default_take.play_rate = vec![0.5, 1.0, 0.0, -1.0, 0.0, 0.0025];
    item.default_take
        .envelopes
        .push(env("PITCHENV", vec![(0.0, 1.0), (2.0, -1.0)]));

    let (_, pitch, _, _) = run_process_item(&item);
    let frames = build_pitch_frames(&pitch, 801);
    assert!((frames[0] - 1.0).abs() < 1e-6, "t=0 → u=0 → +1");
    assert!(frames[400].abs() < 1e-6, "t=2s → u=1 → 0");
    assert!((frames[800] + 1.0).abs() < 1e-6, "t=4s → u=2 → −1");
}

#[test]
fn only_active_take_envelope_is_imported() {
    // 两个 take 各带 PITCHENV（数值刻意区分：default +1、Alt +5）。
    // 无 TAKE SEL → 活跃 take = default take → 偏移 +1；
    // TAKE SEL → 活跃 take = Alt → 偏移 +5。
    let mut item = audio_item(0.0, 2.0);
    item.default_take
        .envelopes
        .push(env("PITCHENV", vec![(0.0, 1.0)]));
    item.takes.push(ReaperTake {
        selected: false,
        name: "Alt".to_string(),
        source: Some(wave_source("C:/missing/alt.wav")),
        envelopes: vec![env("PITCHENV", vec![(0.0, 5.0)])],
        ..ReaperTake::default()
    });

    let (_, pitch, _, _) = run_process_item(&item);
    let frames = build_pitch_frames(&pitch, 401);
    assert!(
        (frames[0] - 1.0).abs() < 1e-6,
        "无 SEL → default take 的包络"
    );

    item.takes[0].selected = true;
    let (_, pitch, _, _) = run_process_item(&item);
    let frames = build_pitch_frames(&pitch, 401);
    assert!(
        (frames[0] - 5.0).abs() < 1e-6,
        "TAKE SEL → 显式 take 的包络"
    );
}

#[test]
fn take_volume_envelope_neutralizes_knob_and_promotes_curve() {
    // take volume 钮 = 2.0 + 激活 VOLENV（0.5 → 1.5）：
    // 绝对包络语义 → 钮被取代（gain = trim × 1.0），包络晋升为音量曲线。
    let mut item = audio_item(0.0, 2.0);
    item.default_take.vol_pan = vec![1.0, 0.0, 2.0, -1.0];
    item.default_take
        .envelopes
        .push(env("VOLENV", vec![(0.0, 0.5), (2.0, 1.5)]));

    let (clips, _, curves, _) = run_process_item(&item);
    assert!(
        (clips[0].gain - 1.0).abs() < 1e-6,
        "gain = trim × 1.0（钮被包络取代），而非 × 2.0"
    );
    assert!((curve_value_at(&curves, "volume", 0) - 0.5).abs() < 1e-6);
    assert!((curve_value_at(&curves, "volume", 400) - 1.5).abs() < 1e-6);
}

#[test]
fn inactive_envelopes_are_ignored() {
    // ACT 0 的 PITCHENV / VOLENV 均忽略：无 pitch 偏移、无音量曲线，
    // 音量钮照常生效（gain = trim × 钮值）。
    let mut item = audio_item(0.0, 2.0);
    item.default_take.vol_pan = vec![1.0, 0.0, 2.0, -1.0];
    item.default_take.envelopes.push(ReaperEnvelope {
        env_type: "PITCHENV".to_string(),
        act: vec![0, -1],
        points: vec![vec![0.0, 3.0, 0.0]],
        ..ReaperEnvelope::default()
    });
    item.default_take.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV".to_string(),
        act: vec![0, -1],
        points: vec![vec![0.0, 0.5, 0.0]],
        ..ReaperEnvelope::default()
    });

    let (clips, pitch, curves, _) = run_process_item(&item);
    assert!((clips[0].gain - 2.0).abs() < 1e-6, "ACT 0 → 钮生效");
    assert!(pitch.is_empty(), "ACT 0 → 无音高偏移");
    assert!(!curves.contains_key("volume"), "ACT 0 → 无音量曲线");
}

#[test]
fn take_pan_envelope_promotes_to_pan_curve() {
    let mut item = audio_item(0.0, 2.0);
    item.default_take
        .envelopes
        .push(env("PANENV", vec![(0.0, -1.0), (2.0, 1.0)]));

    let (_, _, curves, _) = run_process_item(&item);
    // PANENV 输入 -1 → +1（REAPER 语义）→ HS 曲线 +1 → -1。
    assert!((curve_value_at(&curves, "pan", 0) - 1.0).abs() < 1e-6);
    assert!((curve_value_at(&curves, "pan", 400) + 1.0).abs() < 1e-6);
}

// ─── 轨道包络（.rpp / TRACK 块）→ 曲线 ───

#[test]
fn track_envelopes_override_take_and_neutralize_fader() {
    // 轨道：VOLPAN [0.5, 0.8] + VOLENV2 (2.0 → 1.0) + PANENV2 (0.5)
    // + MUTEENV 方波门控（1s..3s 静音）。
    // - VOLENV2 绝对语义 → Track.volume 中性化为 1.0（推子被取代）；
    // - PANENV2 取代声像钮 → 静态 0.8 抑制，曲线 = -0.5（REAPER 0.5 → HS -0.5）；
    // - MUTEENV 乘入门控。
    let mut data = ReaperData::default();
    data.is_track_data = true;
    let mut track = ReaperTrack::default();
    track.vol_pan = vec![0.5, 0.8, -1.0, -1.0, 1.0];
    track
        .envelopes
        .push(env("VOLENV2", vec![(0.0, 2.0), (4.0, 1.0)]));
    track.envelopes.push(env("PANENV2", vec![(0.0, 0.5)]));
    track.envelopes.push(ReaperEnvelope {
        env_type: "MUTEENV".to_string(),
        act: vec![1, -1],
        points: vec![
            vec![0.0, 1.0, 1.0],
            vec![1.0, 0.0, 1.0],
            vec![3.0, 1.0, 1.0],
        ],
        ..ReaperEnvelope::default()
    });
    data.tracks.push(track);

    let result = convert_reaper_data(data, None, 120.0).unwrap();
    let hs_track = &result.timeline.tracks[0];
    assert!(
        (hs_track.volume - 1.0).abs() < 1e-9,
        "VOLENV2 取代推子 → Track.volume 中性化"
    );
    let params = result
        .timeline
        .params_by_root_track
        .values()
        .next()
        .unwrap();
    let volume = params.extra_curves.get("volume").unwrap();
    let pan = params.extra_curves.get("pan").unwrap();
    let fp = FRAME_PERIOD;
    // 音量：包络绝对值（非推子 0.5 的乘积）；末端 = 包络末值 1.0。
    assert!((volume[0] - 2.0).abs() < 1e-3);
    assert!((volume[(4.0 / fp) as usize] - 1.0).abs() < 1e-3);
    // 声像：PANENV2 抑制静态 0.8；REAPER 0.5 在 HS 中是 -0.5。
    assert!((pan[0] + 0.5).abs() < 1e-3);
    // MUTEENV 方波：t∈[1s,3s) 门控 0；t=3s 起恢复。
    // t=3s 处音量包络本身为 1.25（2→1 线性），门控恢复后 = 1.25。
    assert!((volume[(1.0 / fp) as usize] - 0.0).abs() < 1e-3);
    assert!((volume[(2.0 / fp) as usize] - 0.0).abs() < 1e-3);
    assert!((volume[(3.0 / fp) as usize] - 1.25).abs() < 1e-3);
}

// ─── ENVSEG 轨道包络段（item 剪贴板） ───

fn envseg_data(seg_start: f64, seg_len: f64, points: Vec<(f64, f64)>) -> ReaperData {
    let mut data = ReaperData::default();
    data.is_track_data = false;
    data.track_offsets = vec![0];
    let mut track = ReaperTrack::default();
    track.items.push(audio_item(0.0, 2.0));
    track.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV2".to_string(),
        act: vec![1, -1],
        seg_range: Some(vec![seg_start, seg_len, seg_start * 2.0, seg_len * 2.0]),
        points: points.into_iter().map(|(p, v)| vec![p, v, 0.0]).collect(),
        ..ReaperEnvelope::default()
    });
    data.tracks.push(track);
    data
}

fn run_envseg_import(data: ReaperData) -> crate::state::TrackParamsState {
    let result = convert_reaper_items_to_existing_tracks(
        data,
        0.0,
        0,
        &["track_1".to_string()],
        &[1.0],
        120.0,
        0,
    )
    .unwrap();
    result
        .timeline
        .params_by_root_track
        .get("track_1")
        .cloned()
        .unwrap()
}

#[test]
fn envseg_clipboard_segment_imports_to_target_track_curves() {
    // <ENVSEG VOLENV2 SEG_RANGE 10 2 ...>，段内相对点 (0, 0.8) (2, 0.4)。
    // M1（段内相对）：项目位置 = seg_range[0] + PT → t=10..12s。
    let params = run_envseg_import(envseg_data(10.0, 2.0, vec![(0.0, 0.8), (2.0, 0.4)]));
    let volume = params.extra_curves.get("volume").unwrap();
    let fp = FRAME_PERIOD;
    assert!((volume[(10.0 / fp) as usize] - 0.8).abs() < 1e-3);
    assert!((volume[(12.0 / fp) as usize] - 0.4).abs() < 1e-3);
    // 段外为默认（1.0）。
    assert!((volume[(5.0 / fp) as usize] - 1.0).abs() < 1e-6);
}

#[test]
fn envseg_absolute_points_fall_back_to_absolute_interpretation() {
    // seg_range[0]=10 且所有点 ≥ 10（相对解释下不可能出现的形态）→
    // M2 判别：点为绝对工程秒，相对化后段同样落在 t=10..12s。
    let params = run_envseg_import(envseg_data(10.0, 2.0, vec![(10.0, 0.8), (12.0, 0.4)]));
    let volume = params.extra_curves.get("volume").unwrap();
    let fp = FRAME_PERIOD;
    assert!((volume[(10.0 / fp) as usize] - 0.8).abs() < 1e-3);
    assert!((volume[(12.0 / fp) as usize] - 0.4).abs() < 1e-3);
}

#[test]
fn envseg_native_dual_timebase_multitrack_imports_aligned() {
    // 原生多轨形态（ClipboardData/20260908-025849）：
    // - SEG_RANGE = [起秒, 终秒, 起QN, 终QN]（第二字段为终点）；
    // - PT 为工程绝对秒；
    // - 各轨 clip 位置不共享时间范围（轨 1 在 0、轨 2 在 77）。
    // 粘贴对齐（首个位置 → 光标 10s）后：轨 2 的包络必须仍与其 item
    // 同步（87..90.824），不得被相对解释拉回光标附近。
    let mut data = ReaperData::default();
    data.is_track_data = false;
    data.track_offsets = vec![0, 1];
    let mut track0 = ReaperTrack::default();
    track0.items.push(audio_item(0.0, 2.0));
    track0.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV2".to_string(),
        act: vec![1, -1],
        seg_range: Some(vec![0.0, 2.0, 0.0, 4.0]),
        points: vec![
            vec![0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            vec![2.0, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0, 4.0],
        ],
        ..ReaperEnvelope::default()
    });
    let mut track1 = ReaperTrack::default();
    track1.items.push(audio_item(77.0, 3.824479166667));
    track1.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV2".to_string(),
        act: vec![1, -1],
        seg_range: Some(vec![77.0, 80.824479166667, 154.0, 161.648958333334]),
        points: vec![
            vec![77.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 154.0],
            vec![
                80.824479166667,
                1.5,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                161.648958333334,
            ],
        ],
        ..ReaperEnvelope::default()
    });
    data.tracks.push(track0);
    data.tracks.push(track1);

    let result = convert_reaper_items_to_existing_tracks(
        data,
        10.0,
        0,
        &["track_1".to_string(), "track_2".to_string()],
        &[1.0, 1.0],
        120.0,
        0,
    )
    .unwrap();
    let fp = FRAME_PERIOD;
    // item 落点：轨 1 → 10..12；轨 2 → 87..90.824（首个位置对齐光标）。
    let clip_t1 = result
        .timeline
        .clips
        .iter()
        .find(|c| c.track_id == "track_1")
        .unwrap();
    let clip_t2 = result
        .timeline
        .clips
        .iter()
        .find(|c| c.track_id == "track_2")
        .unwrap();
    assert!((clip_t1.start_sec - 10.0).abs() < 1e-6);
    assert!((clip_t2.start_sec - 87.0).abs() < 1e-6);

    let params_t1 = result.timeline.params_by_root_track.get("track_1").unwrap();
    let volume_t1 = params_t1.extra_curves.get("volume").unwrap();
    assert!((volume_t1[(10.0 / fp) as usize] - 0.5).abs() < 1e-3);
    assert!((volume_t1[(12.0 / fp) as usize] - 1.5).abs() < 1e-3);

    // 关键：轨 2 的包络必须落在 item 范围内（87..90.824），而不是被
    // 相对解释拉到光标附近。
    let params_t2 = result.timeline.params_by_root_track.get("track_2").unwrap();
    let volume_t2 = params_t2.extra_curves.get("volume").unwrap();
    assert!(
        (volume_t2[(87.0 / fp) as usize] - 0.5).abs() < 1e-3,
        "轨 2 包络起点 = item 起点"
    );
    // 段末（80.824+10 = 90.824s）为端点值 1.5；t=90 处为线性中间值 ≈1.284。
    let end_frame = (90.824479166667f64 / fp).floor() as usize;
    assert!(
        (volume_t2[end_frame] - 1.5).abs() < 5e-3,
        "轨 2 包络终点 = item 终点（frame {} 实际 {}）",
        end_frame,
        volume_t2[end_frame]
    );
    let mid = volume_t2[(90.0 / fp) as usize];
    assert!((mid - 1.2845).abs() < 5e-3, "线性插值中间值，实际 {}", mid);
    assert!(
        (volume_t2[(10.0 / fp) as usize] - 1.0).abs() < 1e-6,
        "轨 2 的段不得出现在光标附近"
    );
}

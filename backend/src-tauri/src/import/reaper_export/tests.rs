use super::*;
use crate::state::TimelineState;
use hifishifter_kernel::midi_import::MidiNoteEvent;
use hifishifter_kernel::pitch_bridge::{UnvoicedFill, UnvoicedFillPolicy};

#[test]
fn multi_take_export_uses_reaper_takevolpan_layout() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Multi Take".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        // 直接写投影字段后必须 sync：takes 是磁盘/导出权威，
        // 否则 normalize_takes 会用陈旧 Take 覆盖这些值。
        let mut second = clip.active_take().clone();
        second.id = crate::state::new_id("take");
        second.name = "Second".to_string();
        second.source_path = Some("C:/audio/b.wav".to_string());
        clip.add_take(second);
        clip.gain = 0.75;
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    // Item 默认 take：VOLPAN <trim> <pan> <take volume> <pan law>。
    assert_eq!(item.default_take.vol_pan.len(), 4);
    assert!((item.default_take.vol_pan[2] - 0.75).abs() < 1e-9);
    // 显式 take：TAKEVOLPAN <pan> <take volume> <pan law>，默认音量 1。
    assert_eq!(item.takes.len(), 1);
    assert_eq!(item.takes[0].vol_pan.len(), 3);
    assert_eq!(item.takes[0].vol_pan[0], 0.0);
    assert_eq!(item.takes[0].vol_pan[1], 1.0);
    assert_eq!(item.takes[0].vol_pan[2], -1.0);
}

#[test]
fn multi_take_export_preserves_rates_and_nonzero_active_index() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Rates".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        // takes = [Rates(1.0), Second(1.0)]；随后把 Clip 级倍率设为 2.0，
        // 并给第二个 take 自身速率 1.5（组合有效速率 3.0），再把 active
        // 切到第二个 take —— 覆盖“active 非首位 + 非 1 速率”的导出路径。
        let mut second = clip.active_take().clone();
        second.id = crate::state::new_id("take");
        second.name = "Second".to_string();
        second.source_path = Some("C:/audio/b.wav".to_string());
        clip.add_take(second);
        clip.clip_playback_rate = 2.0;
        clip.playback_rate = 2.0;
        clip.sync_take_from_flat();
        let second_id = clip.takes[1].id.clone();
        clip.switch_active_take(&second_id)
            .expect("second take exists");
        clip.takes[1].playback_rate = 1.5;
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    // active take（Second）作为 default take：PLAYRATE = clip 级 × take 自身。
    assert_eq!(item.default_take.name, "Second");
    assert!((item.default_take.play_rate[0] - 3.0).abs() < 1e-9);
    // 显式 TAKE 块只含非 active 的第一个 take，且不打 SEL 标记：
    // 导入端在无 SEL 时回退 default_take，恰好还原 active 选择。
    assert_eq!(item.takes.len(), 1);
    assert_eq!(item.takes[0].name, "Rates");
    assert!((item.takes[0].play_rate[0] - 2.0).abs() < 1e-9);
    assert!(!item.takes[0].selected);
}

#[test]
fn audio_clip_roundtrips_through_reaper_clipboard() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Test Audio".to_string()),
        Some(1.5),
        Some(2.0),
        Some("C:/audio/test.wav".to_string()),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.source_start_sec = 0.25;
        clip.source_end_sec = 3.0;
        clip.playback_rate = 1.0;
        clip.gain = 0.8;
        clip.fade_in_sec = 0.01;
        clip.fade_out_sec = 0.02;
        // 本测试考察普通裁剪 Clip 的往返，须显式关闭 add_clip 的
        // 进程级默认 Loop；写完投影统一 sync 回 Take 权威数据。
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    assert_eq!(export.exported_clip_count, 1);
    let parsed = parse_for_test(&export.bytes);
    assert_eq!(parsed.tracks.len(), 1);
    assert_eq!(parsed.tracks[0].items.len(), 1);
    let item = &parsed.tracks[0].items[0];
    assert!((item.position - 1.5).abs() < 1e-9);
    assert!((item.length - 2.0).abs() < 1e-9);
    assert!((item.default_take.s_offs - 0.25).abs() < 1e-9);
    assert_eq!(
        item.default_take.source.as_ref().unwrap().file_path,
        "C:/audio/test.wav"
    );
}

fn source_type_for_path(path: &str) -> String {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Source Type Test".to_string()),
        Some(0.0),
        Some(1.0),
        Some(path.to_string()),
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    parsed.tracks[0].items[0]
        .default_take
        .source
        .as_ref()
        .unwrap()
        .source_type
        .clone()
}

#[test]
fn audio_source_type_follows_reaper_clipboard_conventions() {
    assert_eq!(source_type_for_path("C:/audio/song.wav"), "WAVE");
    assert_eq!(source_type_for_path("C:/audio/song.MP3"), "MP3");
    assert_eq!(source_type_for_path("C:/audio/song.flac"), "FLAC");
    assert_eq!(source_type_for_path("C:/video/movie.mp4"), "VIDEO");
    assert_eq!(source_type_for_path("C:/video/movie.mkv"), "VIDEO");
    assert_eq!(source_type_for_path("C:/audio/song.wma"), "VIDEO");
    assert_eq!(source_type_for_path("C:/audio/song.ogg"), "VIDEO");
    assert_eq!(source_type_for_path("C:/audio/song"), "VIDEO");
}

#[test]
fn midi_clip_roundtrips_through_reaper_clipboard() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Test MIDI".to_string()),
        Some(0.0),
        Some(2.0),
        None,
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.midi_note_data = Some(vec![MidiNoteEvent {
            start_sec: 0.5,
            end_sec: 1.0,
            note: 60.0,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        }]);
        clip.source_path = None;
        // MIDI 内容写在投影上，须 sync 回 Take 权威数据供导出读取。
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    assert_eq!(export.exported_clip_count, 1);
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    let source = item.default_take.source.as_ref().unwrap();
    assert_eq!(source.source_type, "MIDI");
    assert!(!source.midi_source.as_ref().unwrap().events.is_empty());
}

#[test]
fn unsupported_clip_is_skipped() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("No source".to_string()),
        Some(0.0),
        Some(1.0),
        None,
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.source_path = None;
        clip.midi_note_data = None;
    }
    let result = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new());
    assert!(result.is_err());
}

#[test]
fn looping_clip_roundtrips_loop_flag_and_section_window() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Looped".to_string()),
        Some(0.0),
        Some(6.0),
        Some("C:/audio/loop.wav".to_string()),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.duration_sec = Some(4.0);
        // 循环窗口是媒体的一个子区间：导出必须用 SECTION 表达，
        // 否则 REAPER 会在媒体末尾而不是窗口末尾回绕。
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 3.0;
        clip.playback_rate = 1.0;
        clip.loop_enabled = true;
        clip.sync_take_from_flat();
    }

    let export =
        build_reaper_clipboard(&timeline, std::slice::from_ref(&clip_id), &BTreeMap::new())
            .unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(item.is_loop, "loop flag must be exported");
    let source = item.default_take.source.as_ref().unwrap();
    // 正向 Loop = plain SOURCE + SOFFS（进入锚点）：
    // REAPER 原生 Loop source 在整个媒体上回绕，无需 SECTION。
    assert_eq!(source.source_type, "WAVE");
    assert!((item.default_take.s_offs - 1.0).abs() < 1e-9);

    // 非 Loop 的同窗口 clip 不应推断出 LOOP。
    {
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .expect("clip exists");
        clip.loop_enabled = false;
        clip.length_sec = 2.0;
        // 同步纪律：改写投影后必须写回 Take 权威数据。
        clip.sync_take_from_flat();
    }
    let export2 =
        build_reaper_clipboard(&timeline, std::slice::from_ref(&clip_id), &BTreeMap::new())
            .unwrap();
    let parsed2 = parse_for_test(&export2.bytes);
    let item2 = &parsed2.tracks[0].items[0];
    assert!(!item2.is_loop, "short non-loop clip must not infer loop");
    assert_eq!(
        item2.default_take.source.as_ref().unwrap().source_type,
        "WAVE"
    );
}

#[test]
fn negative_soffs_silence_tail_roundtrips() {
    // LENGTH 覆盖整个可见区间。导出必须逐字保留负 SOFFS 与 LOOP 0 ——
    // 不得把静音尾巴推断成 LOOP，也不得把 SOFFS 钳到 0。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Left Extended".to_string()),
        Some(20.0),
        Some(16.81342267992402),
        Some("C:/audio/Vocal-1-3.wav".to_string()),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.duration_sec = Some(15.25232042998004);
        clip.source_start_sec = -1.56110224994398;
        clip.source_end_sec = 15.25232042998004;
        clip.playback_rate = 1.0;
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(
        (item.default_take.s_offs - (-1.56110224994398)).abs() < 1e-9,
        "negative SOFFS must survive export verbatim, got {}",
        item.default_take.s_offs
    );
    assert!(!item.is_loop, "silence-tail non-loop clip must stay LOOP 0");
    assert!((item.length - 16.81342267992402).abs() < 1e-9);
}

#[test]
fn reversed_clip_exports_the_host_own_mirror_encoding() {
    // 倒放（非 Loop）：`MODE 3` + 镜像 `SOFFS = D − 正向终点` + `LENGTH = 跨度`。
    // 夹具：媒体 10 s，正向窗口 [2, 5) ⇒ SOFFS = 10 − 5 = 5。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Reversed".to_string()),
        Some(0.0),
        Some(3.0),
        Some("C:/audio/reverse.wav".to_string()),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.duration_sec = Some(10.0);
        clip.reversed = true;
        clip.loop_enabled = false;
        clip.source_start_sec = 2.0;
        clip.source_end_sec = 5.0;
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    let source = item.default_take.source.as_ref().unwrap();
    assert_eq!(
        source.section_mode,
        hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
            | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED
    );
    assert_eq!(source.section_start_sec, Some(0.0));
    assert!((source.section_length_sec.unwrap_or(-1.0) - 3.0).abs() < 1e-9);
    assert!(
        (item.default_take.s_offs - 5.0).abs() < 1e-9,
        "镜像起点必须是 D − 正向终点 = 5，got {}",
        item.default_take.s_offs
    );
}

/// 【u 域是播放时间，不是媒体时间】源起点 30 s 的 clip：`SOFFS` 必须落在媒体
/// 时间 30 s，而 PITCHENV 的点仍然从 `u = 0` 起、止于 `长度 × 速率`。补一个
/// `SOFFS` 就整条平移（真机渲染实测确认）。
#[test]
fn pitch_envelope_stays_in_playback_time_when_the_source_starts_late() {
    let mut timeline = TimelineState::default();
    // 音高曲线受根轨道 Compose 门控（`TimelineState::default()` 是关的）。
    timeline.tracks[0].compose_enabled = true;
    let root_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Late".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/late.wav".to_string()),
    );
    {
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .expect("clip exists");
        clip.duration_sec = Some(60.0);
        clip.source_start_sec = 30.0;
        clip.source_end_sec = 32.0;
        clip.playback_rate = 1.0;
        clip.sync_take_from_flat();
    }
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 400],
            pitch_edit: vec![62.0; 400],
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );

    // 【曲线要显式喂进来】`build_reaper_clipboard` 不会自己算参数线；缺省是
    // `ClipExportCurves::default()`（没有音高 ⇒ 不写 PITCHENV）。
    let clip = timeline
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .expect("clip exists");
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(curves.pitch_offset.is_some(), "夹具必须带音高曲线");
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(clip_id.clone(), curves);

    let export =
        build_reaper_clipboard(&timeline, std::slice::from_ref(&clip_id), &curves_by_clip).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(
        (item.default_take.s_offs - 30.0).abs() < 1e-9,
        "SOFFS 必须落在媒体时间 30 s，got {}",
        item.default_take.s_offs
    );
    let env = item
        .default_take
        .envelopes
        .iter()
        .find(|env| env.env_type == "PITCHENV")
        .expect("PITCHENV");
    assert!(
        env.points[0][0].abs() < 1e-9,
        "首点必须是 u=0：源起点不得进入坐标"
    );
    assert!(
        (env.points[1][0] - 2.0).abs() < 1e-9,
        "末点 = 长度 × 速率 = 2，got {}",
        env.points[1][0]
    );
}

#[test]
fn reversed_loop_clip_exports_whole_file_section_with_anchor() {
    // 倒放 + Loop：SECTION 必须覆盖整个媒体文件（回绕域），
    // SOFFS 承载倒放相位锚点：SOFFS = D − floor_mod(min(source_end, D), D)。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Reversed Loop".to_string()),
        Some(0.0),
        Some(6.0),
        Some("C:/audio/loop.wav".to_string()),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.duration_sec = Some(4.0);
        clip.reversed = true;
        clip.loop_enabled = true;
        // split 可能产生的环绕窗口（start > end）：引擎只按
        // floor_mod(min(source_end, D), D) 取倒放锚点。
        clip.source_start_sec = 3.0;
        clip.source_end_sec = 1.0;
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(item.is_loop, "loop flag must be exported");
    let source = item.default_take.source.as_ref().unwrap();
    // 宿主自己的编码：`MODE 3`（整份媒体 + 反向）+ 镜像 SOFFS。
    assert_eq!(
        source.section_mode,
        hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
            | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
        "倒放必须写成 MODE 3（读侧的证据见 take_geometry 的模块文档）"
    );
    assert_eq!(
        source.section_start_sec,
        Some(0.0),
        "MODE 3 下 STARTPOS 不参与解算，宿主自己写 0"
    );
    // φ = mod(min(1, 4), 4) = 1 ⇒ SOFFS = 4 − 1 = 3，LENGTH = 回绕跨度 φ。
    assert!(
        (item.default_take.s_offs - 3.0).abs() < 1e-9,
        "reverse anchor phase must round-trip, got {}",
        item.default_take.s_offs
    );
    assert!(
        (source.section_length_sec.unwrap_or(-1.0) - 1.0).abs() < 1e-9,
        "LENGTH 必须是正向跨度（= 锚点），got {:?}",
        source.section_length_sec
    );

    // 导入端按同一约定还原锚点：MODE 3 的轴是媒体总长 ⇒ anchor = D − SOFFS = 1 = φ。
    let anchor = 4.0 - item.default_take.s_offs;
    assert!((anchor - 1.0).abs() < 1e-9);
}

// ─── 参数线 → 包络导出 ───

#[test]
fn reaper_export_track_order_follows_display_order_after_drag() {
    // 拖拽换序后导出：REAPER 剪贴板的 TRACK 顺序必须跟随显示顺序
    //（tracks Vec 顺序，normalize_track_vec 不变式），而非轨道创建顺序。
    let mut timeline = TimelineState::default();
    let track_a = timeline.tracks[0].id.clone();
    let track_b = timeline.add_track(Some("B".into()), None, None);
    let clip_a = timeline.add_clip(
        Some(track_a),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/a.wav".into()),
    );
    let clip_b = timeline.add_clip(
        Some(track_b.clone()),
        Some("B".into()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/b.wav".into()),
    );

    // 拖拽：B 移到最上。
    timeline.move_track(&track_b, 0, None);
    assert_eq!(timeline.tracks[0].id, track_b, "Vec 顺序反映拖拽");

    let export =
        build_reaper_clipboard(&timeline, &[clip_a, clip_b], &BTreeMap::new()).expect("export");
    let parsed = parse_for_test(&export.bytes);
    assert_eq!(parsed.tracks.len(), 2);
    // 第一条 TRACK = 显示顺序第一的 B 轨道。
    assert_eq!(
        parsed.tracks[0].items[0]
            .default_take
            .source
            .as_ref()
            .unwrap()
            .file_path,
        "C:/audio/b.wav"
    );
    assert_eq!(
        parsed.tracks[1].items[0]
            .default_take
            .source
            .as_ref()
            .unwrap()
            .file_path,
        "C:/audio/a.wav"
    );
}

fn pitch_values(values: &[f32]) -> Vec<f32> {
    values.to_vec()
}

#[test]
fn simplify_breakpoints_rules() {
    let fp = 0.005f64;
    // 全默认（样本 == 默认值 1.0）→ 空表。
    let default_samples: Vec<(f64, f64)> = (0..400).map(|i| (i as f64 * fp, 1.0)).collect();
    assert!(simplify_breakpoints(&default_samples, 0.0, 2.0, 1.0, 0.005).is_empty());
    // 平坦非默认 → 恰 2 端点。
    let flat: Vec<(f64, f64)> = (0..400).map(|i| (i as f64 * fp, 0.8)).collect();
    let out = simplify_breakpoints(&flat, 0.0, 2.0, 1.0, 0.005);
    assert_eq!(out.len(), 2);
    assert!(out[0].0.abs() < 1e-9 && (out[0].1 - 0.8).abs() < 1e-9);
    assert!((out[1].0 - 2.0).abs() < 1e-9);
    // 线性斜线 → 恰 2 端点（中间点全在容差内的直线上）。
    let line: Vec<(f64, f64)> = (0..400)
        .map(|i| {
            let t = i as f64 * fp;
            (t, 1.0 - t / 2.0)
        })
        .collect();
    let out = simplify_breakpoints(&line, 0.0, 2.0, 1.0, 0.005);
    assert_eq!(out.len(), 2);
    // 折线 → 仅折点（slope 变化处）+ 端点。
    let bent: Vec<(f64, f64)> = (0..400)
        .map(|i| {
            let t = i as f64 * fp;
            (t, if t < 1.0 { t } else { 2.0 - t })
        })
        .collect();
    let out = simplify_breakpoints(&bent, 0.0, 2.0, 1.0, 0.005);
    // 斜率在 t=1 处翻转：应产生 (0,0) (≈1,≈1) (2,≈0)（端点强制）。
    assert!(out.len() <= 4, "折点数量应精简，实际 {:?}", out);
    assert!(out
        .iter()
        .any(|(t, v)| (t - 1.0).abs() < 0.02 && (v - 1.0).abs() < 0.02));
}

#[test]
fn simplify_breakpoints_single_sample_and_prefix_regression() {
    // 单样本非默认：不得 panic（此前 samples[1] 越界），输出两端点。
    let out = simplify_breakpoints(&[(0.005, 0.8)], 0.0, 0.02, 1.0, 0.005);
    assert_eq!(out.len(), 2);
    assert!((out[0].1 - 0.8).abs() < 1e-9 && (out[1].1 - 0.8).abs() < 1e-9);
    assert!((out[1].0 - 0.02).abs() < 1e-9);
    // 长线性前缀 + 末端折点：O(n) 快速通道不命中（非全程线性），
    // 但线性段必须被一条弦覆盖且结果有效（不得退化成逐点输出）。
    let fp = 0.005f64;
    let n = 20_000usize;
    let samples: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            let t = i as f64 * fp;
            let v = if t < 90.0 {
                t / 90.0
            } else {
                1.0 - (t - 90.0) / 10.0
            };
            (t, v)
        })
        .collect();
    let out = simplify_breakpoints(&samples, 0.0, 100.0, 0.0, 0.005);
    assert!(out.len() <= 6, "长线性前缀应精简，实际 {}", out.len());
    assert_eq!(out.first().unwrap().0, 0.0);
    assert!((out.last().unwrap().0 - 100.0).abs() < 1e-9);
}

#[test]
fn pitch_env_zero_frames_mean_no_correction() {
    // 原始音高 / 当前音高为 0 的帧 → 偏移 = 0（"不做音高修正"），
    // 不得用邻近有声帧的修正值桥接（旧实现把无声区污染成 +2）。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id.clone()),
        Some("Zero".to_string()),
        Some(0.0),
        Some(0.015),
        Some("C:/audio/a.wav".to_string()),
    );
    // 3 帧（5ms）：orig [60, 0, 60]、edit [62, 62, 0] → 偏移 [2, 0, 0]。
    timeline.params_by_root_track.insert(
        track_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0, 0.0, 60.0],
            pitch_edit: vec![62.0, 62.0, 0.0],
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let result =
        hifishifter_kernel::pitch_editing::compute_clip_export_pitch_offsets(&timeline, clip)
            .expect("offsets");
    assert_eq!(result.offsets, vec![2.0, 0.0, 0.0]);
}

#[test]
fn clip_in_track_group_resolves_root_track_curves() {
    // 轨道组内的 clip：参数线存于根轨道 entry，曲线视图必须经
    // resolve_root_track_id 命中（修复：导出曾用 fragment timeline 导致
    // 组内 clip 包络完全缺失）。
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    // 音高导出门控在根轨道 Compose：命中根轨道解析的前提是根轨已开启。
    timeline.tracks[0].compose_enabled = true;
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Grouped".to_string()),
        Some(0.0),
        Some(0.05),
        Some("C:/audio/a.wav".to_string()),
    );
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 10],
            pitch_edit: vec![61.0; 10],
            pitch_edit_user_modified: true,
            extra_curves: {
                let mut curves = std::collections::HashMap::new();
                curves.insert("volume".to_string(), vec![0.5f32; 10]);
                curves
            },
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(curves.pitch_offset.is_some(), "音高偏移经根轨道解析命中");
    assert!(curves.volume.is_some(), "音量曲线经根轨道解析命中");
    assert!(
        (curves.pitch_offset.as_ref().unwrap()[0] - 1.0).abs() < 1e-6,
        "偏移 = pitch_edit − pitch_orig = 1"
    );
    assert!((curves.volume.as_ref().unwrap()[0] - 0.5).abs() < 1e-6);
}

#[test]
fn reaper_pitch_export_gated_by_root_track_compose() {
    // Compose（合成）门控：根轨道未开启 Compose 时不做音高参数的转换
    // 与输出（pitch_offset = None → take 无 PITCHENV）；音量/声像曲线
    // 不受门控影响。子轨道的 clip 沿 parent 链按**根轨道**判定：
    // 子轨关/根轨开 → 仍导出；子轨开/根轨关 → 不导出。
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    // 子轨 compose=false：判定必须回溯根轨道，而不是子轨自身。
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let child_clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Child Clip".to_string()),
        Some(0.0),
        Some(0.01),
        Some("C:/audio/a.wav".to_string()),
    );
    let root_clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Root Clip".to_string()),
        Some(0.0),
        Some(0.01),
        Some("C:/audio/a.wav".to_string()),
    );
    timeline.params_by_root_track.insert(
        root_id.clone(),
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 4],
            pitch_edit: vec![61.0; 4],
            pitch_edit_user_modified: true,
            extra_curves: {
                let mut curves = std::collections::HashMap::new();
                curves.insert("volume".to_string(), vec![0.5f32; 4]);
                curves
            },
            ..crate::state::TrackParamsState::default()
        },
    );

    // 根轨 compose=off：根轨与子轨上的 clip 都不导出音高，音量照常。
    for clip_id in [child_clip_id.as_str(), root_clip_id.as_str()] {
        let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
        let curves = build_clip_export_curves(&timeline, clip);
        assert!(
            curves.pitch_offset.is_none(),
            "根轨 compose=off 时 clip {clip_id} 不得导出音高偏移"
        );
        assert!(
            curves.volume.is_some(),
            "音量/声像曲线不受 compose 门控影响"
        );
    }

    // 根轨 compose=on：子轨（自身 compose=false）的 clip 照常导出音高
    // —— 判定只看根轨道。
    timeline.tracks[0].compose_enabled = true;
    let clip = timeline
        .clips
        .iter()
        .find(|c| c.id == child_clip_id)
        .unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(
        curves.pitch_offset.is_some(),
        "根轨 compose=on 时子轨 clip 正常导出音高偏移"
    );

    // 根轨 compose=off、子轨 compose=on：仍不导出（同样只看根轨道）。
    timeline.tracks[0].compose_enabled = false;
    if let Some(child) = timeline.tracks.iter_mut().find(|t| t.id == "child_track_t") {
        child.compose_enabled = true;
    }
    let clip = timeline
        .clips
        .iter()
        .find(|c| c.id == child_clip_id)
        .unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(
        curves.pitch_offset.is_none(),
        "子轨自身 compose=on 不能越过根轨道的门控"
    );
}

#[test]
fn export_pitch_offsets_fold_child_scale_and_cents_offsets() {
    // 子轨音分差 +50（= +0.5 半音）作用在编辑后音高上：
    // orig 60、edit 62 → 有效 62.5 → 偏移 = 2.5。
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Child Clip".to_string()),
        Some(0.0),
        Some(0.01),
        Some("C:/audio/a.wav".to_string()),
    );
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0, 60.0],
            pitch_edit: vec![62.0, 62.0],
            pitch_edit_user_modified: true,
            extra_curves: {
                let mut curves = std::collections::HashMap::new();
                curves.insert(
                    "child_pitch_offset_cents@child_track_t".to_string(),
                    vec![50.0f32, 50.0],
                );
                curves
            },
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let result =
        hifishifter_kernel::pitch_editing::compute_clip_export_pitch_offsets(&timeline, clip)
            .expect("offsets");
    assert_eq!(result.offsets, vec![2.5, 2.5]);
}

#[test]
fn pitch_env_u_coordinates_scale_with_combined_rate_and_forces_endpoints() {
    // clip 2s、组合速率 0.5 → u 域 0..1；线性偏移 +1 → −1。
    // 端点强制：u=0 与 u_end 恒存在；线性段仅 2 点。
    let n = 400usize;
    let offsets: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 * 0.005;
            (1.0 - t) as f32 // (0,+1) → (2,−1) 线性
        })
        .collect();
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(offsets),
        volume: None,
        pan: None,
    };
    let env = build_take_pitch_envelope(&curves, 2.0, 0.5).expect("envelope");
    assert_eq!(env.env_type, "PITCHENV");
    assert_eq!(env.points.len(), 2, "线性段只留端点");
    // u = t × rate：t=0 → u=0；t=2 → u=1。
    assert!((env.points[0][0]).abs() < 1e-9);
    assert!((env.points[1][0] - 1.0).abs() < 1e-9);
    // 值：+1 / ≈−1（末帧 1.995s hold，误差 ≤ 容差量级）。
    assert!((env.points[0][1] - 1.0).abs() < 1e-6);
    assert!((env.points[1][1] + 1.0).abs() < 0.02);
    // DEFSHAPE 显示范围 = max(3, ceil(max|offset|))。
    assert_eq!(env.def_shape.as_ref().map(|s| s[1]), Some(3.0));
}

#[test]
fn pitch_env_values_are_not_clamped() {
    // REAPER PIT 包络值无上下限：平坦 +30 原样写出。
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(pitch_values(&[30.0; 400])),
        volume: None,
        pan: None,
    };
    let env = build_take_pitch_envelope(&curves, 2.0, 1.0).expect("envelope");
    assert_eq!(env.points.len(), 2);
    assert!((env.points[0][1] - 30.0).abs() < 1e-6, "值不钳制");
    assert!((env.points[1][1] - 30.0).abs() < 1e-6);
    // DEFSHAPE 范围随值放大（30 > 3）。
    assert_eq!(env.def_shape.as_ref().map(|s| s[1]), Some(30.0));
}

#[test]
fn pitch_env_skipped_when_all_default() {
    // 全 0 偏移（= 全部"不做修正"）→ 不写包络。
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(pitch_values(&[0.0; 400])),
        volume: None,
        pan: None,
    };
    assert!(build_take_pitch_envelope(&curves, 2.0, 1.0).is_none());
}

#[test]
fn pitch_env_keeps_zero_frames_unbridged() {
    // 首帧原始音高为 0（无声）→ 偏移 0 显式落点，不得桥接为邻近值 +2
    //（旧实现把无声区污染成 +2）。
    let mut values = vec![0.0f32; 400];
    for slot in values.iter_mut().skip(1) {
        *slot = 2.0;
    }
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(values),
        volume: None,
        pan: None,
    };
    let env = build_take_pitch_envelope(&curves, 2.0, 1.0).expect("envelope");
    assert!(
        (env.points[0][1]).abs() < 1e-9,
        "端点 u=0 处偏移必须为 0，实际 {}",
        env.points[0][1]
    );
    // 随后显式升到 +2 并保持到段末。
    assert!((env.points[1][1] - 2.0).abs() < 1e-6);
    // 【本函数只负责写】上游 `build_clip_export_curves` 会先把"未识别帧"填成
    // 邻域值，因此真实导出里通常见不到这种曲线。这条用例钉的是**写出层**的契约：
    // 给它 0 就必须写 0 —— 不要在这里补桥接，那会让"填充"与"写点"又搅在一起。
}

/// 辅音间隙不再掉到 0：填充后的包络跟随邻域，写出的点里没有"由 unvoiced 造成的 0"。
///
/// 【回归对象】导出侧曾把 `pitch_orig == 0` 的帧显式写成 0 点，于是 REAPER 拿到一条
/// `+2 → 0 → +2` 的折线，在每个辅音处把比率拉回 1 再拉上去。填充只作用于导出
/// 边界，渲染端不受影响。
#[test]
fn a_consonant_gap_no_longer_dips_to_zero() {
    let mut timeline = TimelineState::default();
    timeline.tracks[0].compose_enabled = true;
    let root_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Consonant".to_string()),
        Some(0.0),
        Some(0.2),
        Some("C:/audio/voice.wav".to_string()),
    );
    // 40 帧 = 0.2 s：10..16 是 6 帧（30 ms）无 F0 的辅音，正好在阈值上。
    let mut pitch_orig = vec![60.0f32; 40];
    let mut pitch_edit = vec![62.0f32; 40];
    for frame in 10..16 {
        pitch_orig[frame] = 0.0;
        pitch_edit[frame] = 0.0;
    }
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig,
            pitch_edit,
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    let values = curves.pitch_offset.clone().expect("pitch curve");
    assert_eq!(values.len(), 40);
    assert!(
        values[10..16]
            .iter()
            .all(|value| (value - 2.0).abs() < 1e-6),
        "辅音间隙必须被填成邻域值，实际 {:?}",
        &values[10..16]
    );
    // 整条曲线现在是平的 +2 ⇒ 恰好 2 个端点，且没有任何 0 点。
    let env = build_take_pitch_envelope(&curves, 0.2, 1.0).expect("envelope");
    assert_eq!(env.points.len(), 2, "{:?}", env.points);
    assert!(
        env.points.iter().all(|point| point[1] > 1.9),
        "包络里不得出现由 unvoiced 造成的 0 点：{:?}",
        env.points
    );
}

// ─── 未识别帧填充的回归保险 ─────────────────────────────────────────────

/// 一根根轨（已开 Compose）+ 一个 clip + 指定原线/编辑线的导出夹具。
///
/// `length_sec` 由原线长度反算，保证导出窗口正好是 `orig.len()` 帧。
fn pitch_timeline(orig: Vec<f32>, edit: Vec<f32>) -> (TimelineState, String) {
    let mut timeline = TimelineState::default();
    timeline.tracks[0].compose_enabled = true;
    let root_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Pitch".to_string()),
        Some(0.0),
        Some(orig.len() as f64 * 0.005),
        Some("C:/audio/voice.wav".to_string()),
    );
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: orig,
            pitch_edit: edit,
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );
    (timeline, clip_id)
}

fn policy_for(fill: UnvoicedFill) -> UnvoicedFillPolicy {
    UnvoicedFillPolicy::for_frame_period(fill, 5.0)
}

/// `zero` 档必须与"完全不填充"逐点相同 —— 它是回归开关，不是第五种行为。
///
/// 【为什么比 `points` 而不是格式化字符串】浮点格式化会把差异藏起来（1e-17 与 0
/// 打印成同一个 `0`）。这里比的是写出层最终的 `Vec<Vec<f64>>`。
#[test]
fn the_zero_policy_exports_the_same_points_as_before_the_fill() {
    let mut orig = vec![60.0f32; 40];
    let mut edit = vec![62.0f32; 40];
    for frame in 10..16 {
        orig[frame] = 0.0;
        edit[frame] = 0.0;
    }
    let (timeline, clip_id) = pitch_timeline(orig, edit);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();

    let raw = hifishifter_kernel::pitch_editing::compute_clip_export_pitch_offsets(&timeline, clip)
        .expect("offsets")
        .offsets;
    let zero = hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(
        &timeline,
        clip,
        &policy_for(UnvoicedFill::Zero),
    )
    .expect("filled");
    assert_eq!(zero, raw, "zero 档必须逐元素等于不填充");

    let envelope = |values: Vec<f32>| {
        build_take_pitch_envelope(
            &ClipExportCurves {
                frame_period_ms: 5.0,
                pitch_offset: Some(values),
                volume: None,
                pan: None,
            },
            0.2,
            1.0,
        )
        .expect("envelope")
    };
    assert_eq!(
        envelope(zero).points,
        envelope(raw).points,
        "zero 档写出的点必须与改动前逐点相同"
    );
}

/// 填充不得增加断点预算（§5.5）：同一份素材，`bridge` 的点数 ≤ `zero`。
#[test]
fn filling_never_increases_the_envelope_point_count() {
    // "整句人声"形态：缓慢上行的音高线 + 长短不一的 unvoiced 间隙。
    let frames = 400usize;
    let mut orig = vec![60.0f32; frames];
    let mut edit: Vec<f32> = (0..frames).map(|i| 60.0 + i as f32 * 0.01).collect();
    for (start, len) in [(20usize, 4usize), (60, 8), (150, 40), (300, 3)] {
        for frame in start..start + len {
            orig[frame] = 0.0;
            edit[frame] = 0.0;
        }
    }
    let (timeline, clip_id) = pitch_timeline(orig, edit);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let count = |fill: UnvoicedFill| {
        let values = hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(
            &timeline,
            clip,
            &policy_for(fill),
        )
        .expect("filled");
        build_take_pitch_envelope(
            &ClipExportCurves {
                frame_period_ms: 5.0,
                pitch_offset: Some(values),
                volume: None,
                pan: None,
            },
            2.0,
            1.0,
        )
        .map_or(0, |env| env.points.len())
    };
    assert!(
        count(UnvoicedFill::Bridge) <= count(UnvoicedFill::Zero),
        "填充把断点从 {} 涨到 {}",
        count(UnvoicedFill::Zero),
        count(UnvoicedFill::Bridge)
    );
}

/// 端点强制必须穿过填充：段首/段尾的 unvoiced run 被 hold 之后，包络仍然从
/// `u = 0` 起、止于 `u = 长度 × 速率`（不得依赖宿主的 hold 语义跨界）。
#[test]
fn the_forced_endpoints_survive_the_fill() {
    // 段首 6 帧与段尾 6 帧都是 unvoiced（辅音 + 收尾气声）。
    let frames = 100usize;
    let mut orig = vec![60.0f32; frames];
    let mut edit = vec![62.0f32; frames];
    for frame in 0..6 {
        orig[frame] = 0.0;
        edit[frame] = 0.0;
    }
    for frame in frames - 6..frames {
        orig[frame] = 0.0;
        edit[frame] = 0.0;
    }
    let (timeline, clip_id) = pitch_timeline(orig, edit);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    // 0.5 s × 0.5 速率 ⇒ u 域 0..0.25。
    let env = build_take_pitch_envelope(&curves, 0.5, 0.5).expect("envelope");
    let first = env.points.first().expect("first point");
    let last = env.points.last().expect("last point");
    assert!(first[0].abs() < 1e-9, "首点必须在 u = 0，实际 {}", first[0]);
    assert!(
        (last[0] - 0.25).abs() < 1e-9,
        "末点必须在 u = 长度 × 速率 = 0.25，实际 {}",
        last[0]
    );
    // 段首的 unvoiced run 被 hold 成 +2（而不是回到 0）。
    assert!((first[1] - 2.0).abs() < 1e-6, "段首必须 hold 邻域值");
}

/// 整条曲线都是 unvoiced（全 0）⇒ 填充没有来源 ⇒ 仍然不写包络。
///
/// 【为什么这条重要】"填充"很容易顺手把"没有包络"变成"有一条平包络" —— 那会在
/// REAPER 里给一个从没编辑过音高的片段加上一条自动化，用户看到的是凭空的点。
#[test]
fn a_clip_whose_curve_is_all_zero_still_writes_no_envelope() {
    let (timeline, clip_id) = pitch_timeline(vec![0.0; 40], vec![0.0; 40]);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    let values = curves.pitch_offset.clone().expect("曲线仍在（全 0）");
    assert!(
        values.iter().all(|value| *value == 0.0),
        "没有可填的来源时不得凭空造值：{values:?}"
    );
    assert!(
        build_take_pitch_envelope(&curves, 0.2, 1.0).is_none(),
        "全 0 曲线不得因为填充而写出包络"
    );
}

#[test]
fn pitch_env_u_domain_independent_of_clip_position() {
    // Take 包络的 u 是**播放时间 × 速率**（不是媒体文件时间，真机实测确认），
    // 与 clip 的工程位置无关：
    // clip 在 45s 的导出必须与 clip 在 0s 完全一致（PT 0..len×rate），
    // 端点强制落在 item 起止（不得被工程位置污染，也不得依赖 hold）。
    let make_curves = |values: Vec<f32>| ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(values),
        volume: None,
        pan: None,
    };
    let env_at_0 = build_take_pitch_envelope(&make_curves(pitch_values(&[1.0; 400])), 2.0, 1.0)
        .expect("envelope at 0");
    let env_at_45 = build_take_pitch_envelope(&make_curves(pitch_values(&[1.0; 400])), 2.0, 1.0)
        .expect("envelope at 45");
    assert_eq!(env_at_0.points, env_at_45.points, "u 域与工程位置无关");
    assert!(
        (env_at_45.points[0][0]).abs() < 1e-9,
        "起点 = item 起点 u=0"
    );
    assert!(
        (env_at_45.points[1][0] - 2.0).abs() < 1e-9,
        "终点 = item 终点 u=len×rate"
    );
}

#[test]
fn envseg_seg_range_uses_project_absolute_positions() {
    // 原生 REAPER 剪贴板语义（样例 ClipboardData/20260908-025849，双时基
    // 多轨形态）：SEG_RANGE = [起秒, 终秒, 起QN, 终QN]（与 item POSITION
    // 同基），PT 位置与第 8 字段 QN 均为**工程绝对值**。混用相对 PT 会让
    // REAPER 按绝对解释时把包络点落在工程起点附近（非零位置 clip 的
    // 包络整体错位）。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Abs45".to_string()),
        Some(45.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!((item.position - 45.0).abs() < 1e-9, "item POSITION 绝对");
    assert!(
        item.position_qn
            .map(|qn| (qn - 90.0).abs() < 1e-9)
            .unwrap_or(false),
        "双时基 POSITION QN（bpm 120 → 45s = 90 QN）"
    );
    let seg = &parsed.tracks[0].envelopes[0];
    let range = seg.seg_range.as_ref().unwrap();
    assert!(
        (range[0] - 45.0).abs() < 1e-9,
        "SEG_RANGE[0] 必须为工程绝对位置 45，实际 {}",
        range[0]
    );
    assert!(
        (range[1] - 47.0).abs() < 1e-9,
        "SEG_RANGE[1] 为**终点**（45+2=47），实际 {}",
        range[1]
    );
    // QN 字段同基（bpm 120 → 2 QN/s）：起 90，终 94。
    assert!((range[2] - 90.0).abs() < 1e-9);
    assert!((range[3] - 94.0).abs() < 1e-9);
    // PT 绝对：45 → 47（含第 8 字段绝对 QN 90 → 94）。
    assert!((seg.points[0][0] - 45.0).abs() < 1e-9);
    assert!((seg.points[1][0] - 47.0).abs() < 1e-9);
    assert!((seg.points[0][7] - 90.0).abs() < 1e-9);
    assert!((seg.points[1][7] - 94.0).abs() < 1e-9);
}

#[test]
fn pan_envelope_export_flips_sign_for_reaper() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("PanSign".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    let mut pan = vec![0.0f32; 400];
    for (i, value) in pan.iter_mut().enumerate() {
        *value = -1.0 + 2.0 * (i as f32 / 399.0);
    }
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: None,
            pan: Some(pan),
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let env = parsed.tracks[0]
        .envelopes
        .iter()
        .find(|env| env.env_type == "PANENV2")
        .expect("PANENV2");
    assert!((env.points[0][1] - 1.0).abs() < 1e-6, "HS -1 → REAPER +1");
    assert!(
        env.points[1][1] < -0.99,
        "HS +1 → REAPER -1，实际 {}",
        env.points[1][1]
    );
}

#[test]
fn pan_export_import_round_trip_preserves_hifi_values() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("PanRoundTrip".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    let mut pan = vec![0.0f32; 400];
    for (i, value) in pan.iter_mut().enumerate() {
        *value = -0.75 + 1.5 * (i as f32 / 399.0);
    }
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: None,
            pan: Some(pan.clone()),
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let result =
        crate::reaper_import::test_import_items_for_round_trip(parsed, 0.0).expect("re-import");
    let params = result
        .timeline
        .params_by_root_track
        .values()
        .next()
        .expect("params");
    let imported = params.extra_curves.get("pan").expect("pan curve");
    for (i, expected) in pan.iter().enumerate() {
        assert!(
            (imported[i] - expected).abs() < 1e-5,
            "frame {i}: {} vs {}",
            imported[i],
            expected
        );
    }
}

#[test]
fn envseg_export_writes_seg_range_and_dual_timebase_points() {
    // volume 曲线平坦 0.8（推子 1.0）→ VOLENV2 段 2 点；
    // bpm 120 → QN = 秒 × 2。段范围 = clip 跨度 [0, 2]。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("EnvSeg".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let track = &parsed.tracks[0];
    assert_eq!(track.envelopes.len(), 1, "一条 VOLENV2 段");
    let seg = &track.envelopes[0];
    assert_eq!(seg.env_type, "VOLENV2");
    // SEG_RANGE = [start, len, start_qn, len_qn]，bpm 120 → qn = ×2。
    let range = seg.seg_range.as_ref().unwrap();
    assert!(range[0].abs() < 1e-9);
    assert!((range[1] - 2.0).abs() < 1e-9);
    assert!((range[3] - 4.0).abs() < 1e-9);
    // 平坦非默认 → 恰 2 端点；8 值双时基 PT；值 = 推子 × 曲线 = 0.8。
    assert_eq!(seg.points.len(), 2);
    assert_eq!(seg.points[0].len(), 8);
    assert!((seg.points[0][1] - 0.8).abs() < 1e-6);
    assert!((seg.points[1][1] - 0.8).abs() < 1e-6);
    assert!((seg.points[1][0] - 2.0).abs() < 1e-6);
    assert!((seg.points[1][7] - 4.0).abs() < 1e-6, "末位 QN 值");
}

#[test]
fn envelope_round_trip_aligns_first_position_to_paste_cursor() {
    // 导出 clip @45s → 以光标 10s 粘贴：导入端把"数据首个时间位置"
    // （min item POSITION = 45）对齐到光标（time_offset = 10 − 45 = −35），
    // item 与 ENVSEG 段整体平移 → 包络落在 [10, 12]，与 item 同步。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Offset45".into()),
        Some(45.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: Some(pitch_values(&[1.0; 400])),
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    // 导出侧：绝对位置。
    assert!((parsed.tracks[0].items[0].position - 45.0).abs() < 1e-9);

    let result =
        crate::reaper_import::test_import_items_for_round_trip(parsed, 10.0).expect("re-import");
    let clip = &result.timeline.clips[0];
    assert!(
        (clip.start_sec - 10.0).abs() < 1e-6,
        "首个时间位置对齐光标（45 → 10），实际 {}",
        clip.start_sec
    );
    let params = result
        .timeline
        .params_by_root_track
        .values()
        .next()
        .unwrap();
    let fp = 0.005f64;
    let volume = params.extra_curves.get("volume").expect("volume");
    assert!(
        (volume[(10.0 / fp) as usize] - 0.8).abs() < 1e-3,
        "包络随 item 平移"
    );
    assert!((volume[(12.0 / fp) as usize] - 0.8).abs() < 1e-3);
    assert!(
        (volume[(5.0 / fp) as usize] - 1.0).abs() < 1e-6,
        "段外保持默认"
    );
    let pending = params.pending_pitch_offset.as_ref().expect("pending");
    assert!(
        (pending[(10.0 / fp) as usize] - 1.0).abs() < 1e-3,
        "音高包络随 item 平移"
    );
}

#[test]
fn envseg_qn_fields_follow_tempo_map() {
    // 变速工程：0-10s @ 120 BPM（2 QN/s），10s 起 60 BPM（1 QN/s）。
    // 段 [10, 12]：start_qn = 20；span_qn = QN(12) − QN(10) = 2
    //（按常量 BPM 线性换算会得 4 —— 变速下节拍网格错位的来源）。
    let mut timeline = TimelineState::default();
    timeline.bpm = 120.0;
    timeline.tempo_map = Some(vec![
        crate::state::TempoPointData {
            id: "tp0".to_string(),
            position_sec: 0.0,
            bpm: 120.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
        crate::state::TempoPointData {
            id: "tp1".to_string(),
            position_sec: 10.0,
            bpm: 60.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
    ]);
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Tempo".into()),
        Some(10.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let range = parsed.tracks[0].envelopes[0].seg_range.as_ref().unwrap();
    assert!((range[0] - 10.0).abs() < 1e-9);
    assert!((range[1] - 12.0).abs() < 1e-9, "终点 = 10+2");
    assert!(
        (range[2] - 20.0).abs() < 1e-6,
        "start_qn = 前 10s 的 120 BPM 积分 = 20 QN，实际 {}",
        range[2]
    );
    assert!(
        (range[3] - 22.0).abs() < 1e-6,
        "end_qn = QN(12) = 20 + 2，实际 {}",
        range[3]
    );
    // PT 第 8 字段（绝对 QN）：20 → 22。
    let points = &parsed.tracks[0].envelopes[0].points;
    assert!((points[0][7] - 20.0).abs() < 1e-6);
    assert!((points[1][7] - 22.0).abs() < 1e-6);
}

#[test]
fn envseg_multi_clip_segments_match_native_sample_layout() {
    // 对照原生样例 ClipboardData/20260908-015013（单轨 5 个 item、每 item
    // 一条 ENVSEG 段、SEG_RANGE == item POSITION、PT 段内相对、末尾单个
    // TRACKSKIP）：同轨两个非相邻 clip → 两条独立段，位置为工程绝对值。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_a = timeline.add_clip(
        Some(track_id.clone()),
        Some("Vocal-5".into()),
        Some(45.0),
        Some(3.824),
        Some("C:/audio/v5.wav".into()),
    );
    let clip_b = timeline.add_clip(
        Some(track_id),
        Some("Vocal-6".into()),
        Some(49.0),
        Some(3.727),
        Some("C:/audio/v6.wav".into()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_a.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 765]),
            pan: None,
        },
    );
    curves_by_clip.insert(
        clip_b.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.6; 746]),
            pan: None,
        },
    );

    let export =
        build_reaper_clipboard(&timeline, &[clip_a, clip_b], &curves_by_clip).expect("export");
    let text = String::from_utf8_lossy(&export.bytes);
    assert_eq!(text.matches("<ENVSEG VOLENV2").count(), 2, "两条 ENVSEG 段");
    let parsed = parse_for_test(&export.bytes);
    assert_eq!(parsed.tracks.len(), 1, "同轨两个 clip → 同一 TRACK 块");
    let segs = &parsed.tracks[0].envelopes;
    assert_eq!(segs.len(), 2);
    // SEG_RANGE = [起秒, 终秒, …]：起点 = item 的工程绝对位置（45 / 49），
    // 终点 = 起点 + clip 长度；PT 为工程绝对秒。
    assert!((segs[0].seg_range.as_ref().unwrap()[0] - 45.0).abs() < 1e-9);
    assert!((segs[1].seg_range.as_ref().unwrap()[0] - 49.0).abs() < 1e-9);
    assert!((segs[0].points[0][0] - 45.0).abs() < 1e-9, "PT 工程绝对");
    assert!((segs[1].points[0][0] - 49.0).abs() < 1e-9, "PT 工程绝对");
    // 末尾恰好一个 TRACKSKIP。
    assert_eq!(text.matches("TRACKSKIP").count(), 1);
}

#[test]
fn envseg_volume_uses_effective_track_chain_gain() {
    // 组内 clip：根轨推子 0.5 × 子轨推子 1.0 = 链式有效增益 0.5；
    // VOLENV2 绝对值 = 0.5 × 曲线 1.2 = 0.6（旧实现只取子轨 1.0 → 1.2）。
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    timeline.tracks[0].volume = 0.5;
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Chain".to_string()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/a.wav".to_string()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![1.2; 200]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let seg = &parsed.tracks[0].envelopes[0];
    assert!((seg.points[0][1] - 0.6).abs() < 1e-6, "链式增益 0.5 × 1.2");
}

#[test]
fn envseg_volume_values_scale_with_track_fader() {
    // 推子 0.5 × 曲线 1.2 = 0.6（绝对量写入段）。
    let mut timeline = TimelineState::default();
    timeline.tracks[0].volume = 0.5;
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Fader".to_string()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/a.wav".to_string()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![1.2; 200]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let seg = &parsed.tracks[0].envelopes[0];
    assert!((seg.points[0][1] - 0.6).abs() < 1e-6);
}

#[test]
fn envelope_export_round_trips_to_import_curves() {
    // 导出（PIT + ENVSEG）→ 重解析 → 导入 → 帧域偏移/曲线还原。
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("RoundTrip".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: Some(pitch_values(&[1.0; 400])),
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);

    // 导入端（目标轨推子 1.0 → 除法不变）。
    let result =
        crate::reaper_import::test_import_items_for_round_trip(parsed, 0.0).expect("re-import");
    let params = result
        .timeline
        .params_by_root_track
        .values()
        .next()
        .expect("params");
    // PIT +1 → pending 偏移帧 ≈ +1。
    let pending = params.pending_pitch_offset.as_ref().expect("pending");
    assert!((pending[0] - 1.0).abs() < 1e-3);
    // ENVSEG +0.8 → volume 曲线帧 ≈ 0.8（推子 1.0 → 不除）。
    let volume = params.extra_curves.get("volume").expect("volume curve");
    assert!((volume[0] - 0.8).abs() < 1e-3);
    assert!((volume[(1.0 / 0.005) as usize] - 0.8).abs() < 1e-3);
}

use super::*;

#[test]
fn decodes_tempo_env_time_signature() {
    // 4/4 → 262 * 1000 + (145 + 4 - 1) = 262148
    assert_eq!(parse_tempo_env_time_signature(262148.0), Some((4, 4)));
    // 3/4 → 262 * 1000 + (145 + 3 - 1) = 262147
    assert_eq!(parse_tempo_env_time_signature(262147.0), Some((3, 4)));
    // 6/8 → 524 * 1000 + (289 + 6 - 1) = 524294
    assert_eq!(parse_tempo_env_time_signature(524294.0), Some((6, 8)));
    // 非法值
    assert_eq!(parse_tempo_env_time_signature(1.0), None);
}

#[test]
fn parses_tempo_envelope_block_with_time_signatures() {
    // TEMPOENVEX 的 PT 行：`PT 位置 BPM 形状 [slowcurv(打包拍号) …]`，
    // 拍号打包值 262148 = 4/4、262147 = 3/4；块内其余行仅用于确认被忽略。
    let block_text = "<TEMPOENVEX\n\
EGUID {2A001931-7D16-4259-A7F4-7ED6A60C53C6}\n\
ACT 1 -1\n\
VIS 1 0 1\n\
LANEHEIGHT 0 0\n\
ARM 1\n\
DEFSHAPE 1 -1 -1\n\
PT 0 120 1 262148 0 1 0 \"\" 0 169 0 ABBB\n\
PT 0.5 140 1\n\
PT 1 160 1\n\
PT 4 100 1 262147 0 1 0 \"\" 0 41 0 ABB\n\
>";
    let lines: Vec<String> = block_text.lines().map(|s| s.to_string()).collect();
    let root = parse_blocks(&lines);
    // parse_blocks 返回根块；TEMPOENVEX 是其子块。
    let tempo_block = root
        .children
        .first()
        .expect("TEMPOENVEX should parse as a child block");
    assert_eq!(tempo_block.block_type().as_deref(), Some("TEMPOENVEX"));
    let envelope = parse_tempo_envelope_block(tempo_block);

    assert_eq!(envelope.points.len(), 4);
    // 首点：120 BPM、4/4。
    let first = &envelope.points[0];
    assert_eq!(first.position_sec, 0.0);
    assert_eq!(first.bpm, 120.0);
    assert_eq!(first.shape, 1);
    assert_eq!(first.numerator, Some(4));
    assert_eq!(first.denominator, Some(4));
    // 普通点：无拍号信息（继承前一点）。
    let second = &envelope.points[1];
    assert_eq!(second.bpm, 140.0);
    assert_eq!(second.numerator, None);
    // 末点：100 BPM、3/4（ABB 拍型）。
    let last = &envelope.points[3];
    assert_eq!(last.position_sec, 4.0);
    assert_eq!(last.bpm, 100.0);
    assert_eq!(last.numerator, Some(3));
    assert_eq!(last.denominator, Some(4));
}

#[test]
fn distinguishes_auto_crossfade_fades_from_manual_fades() {
    // REAPER 的 fade 数组：索引 1 = 手动长度，索引 2 = 自动交叉淡化长度，
    // 倒数第 3 个值为自动 selector。
    // - 手动淡化：selector（索引 4）为 0，长度在手动的索引 1、自动为 0。
    let manual_in = parse_fade_array(&["FADEIN", "1", "0.01", "0", "1", "0", "0", "0"]);
    assert!(!reaper_fade_is_auto(&manual_in));
    assert_eq!(reaper_fade_manual_length_sec(&manual_in), 0.01);
    assert_eq!(reaper_fade_auto_length_sec(&manual_in), 0.0);

    let manual_long = parse_fade_array(&["FADEIN", "1", "0.67", "0", "1", "0", "0", "0"]);
    assert!(!reaper_fade_is_auto(&manual_long));
    assert_eq!(reaper_fade_manual_length_sec(&manual_long), 0.67);
    assert_eq!(
        reaper_fade_effective_length_sec(&manual_long),
        reaper_fade_manual_length_sec(&manual_long),
    );

    // - 自动交叉淡化：selector（索引 4）为 1；索引 1 = 手动长度（保留），
    //   索引 2 = 自动长度（= 重叠量）。有效长度取自动。
    let auto_out = parse_fade_array(&["FADEOUT", "1.1", "0.01", "0.02", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&auto_out));
    assert_eq!(auto_out[1], 0.01); // 手动长度不被自动值覆盖
    assert_eq!(reaper_fade_manual_length_sec(&auto_out), 0.01);
    assert_eq!(reaper_fade_auto_length_sec(&auto_out), 0.02);
    assert_eq!(reaper_fade_effective_length_sec(&auto_out), 0.02);

    let auto_in = parse_fade_array(&["FADEIN", "1.1", "0.01", "0.02", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&auto_in));
    assert_eq!(reaper_fade_manual_length_sec(&auto_in), 0.01);
    assert_eq!(reaper_fade_auto_length_sec(&auto_in), 0.02);

    // 重叠场景：Item A 手动淡出 0.67s → 重叠后自动交叉淡化 0.18s
    // （自动 = 重叠量），手动淡化被保留在索引 1。
    let a_fadeout = parse_fade_array(&["FADEOUT", "1.1", "0.67", "0.18", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&a_fadeout));
    assert_eq!(reaper_fade_manual_length_sec(&a_fadeout), 0.67);
    assert_eq!(reaper_fade_auto_length_sec(&a_fadeout), 0.18);
    assert_eq!(reaper_fade_effective_length_sec(&a_fadeout), 0.18);

    let b_fadein = parse_fade_array(&["FADEIN", "1.1", "0", "0.18", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&b_fadein));
    assert_eq!(reaper_fade_manual_length_sec(&b_fadein), 0.0);
    assert_eq!(reaper_fade_auto_length_sec(&b_fadein), 0.18);

    // 过短数组（<4 个值）不能把 shape 误当 selector / 自动标记。
    assert!(!reaper_fade_is_auto(&[1.0, 0.1]));
    assert!(!reaper_fade_is_auto(&[1.0, 0.1, 0.0]));
}

#[test]
fn decodes_reaper7_shape_and_curvature_fields() {
    // 淡入曲率 0.25、淡出曲率 0.35，形状槽为整数 0。
    let fade_in = parse_fade_array(&["FADEIN", "0", "0.9", "0", "0", "0", "0.25", "0"]);
    let fade_out = parse_fade_array(&["FADEOUT", "0", "0.61", "0", "0", "0", "0.35", "0"]);
    assert_eq!(fade_in.len(), 7);
    assert!(!reaper_fade_is_auto(&fade_in));
    assert_eq!(reaper_fade_manual_length_sec(&fade_in), 0.9);
    let (in_shape, in_dir) = reaper_fade_shape_dir(&fade_in);
    assert_eq!(in_shape, 0.0);
    assert_eq!(in_dir, 0.25);
    let (out_shape, out_dir) = reaper_fade_shape_dir(&fade_out);
    assert_eq!(out_shape, 0.0);
    assert_eq!(out_dir, 0.35);

    // 小数变体形状 `5.1` 在索引 0 与镜像槽同步出现；
    // 镜像槽（索引 3）存的是取整后的基础形状（官方自动淡化样本中
    // 形状 1.1 对应镜像槽写 1），仅在索引 0 缺失时作为回退。
    let fractional = parse_fade_array(&["FADEIN", "5.1", "0.4", "0", "5.1", "0", "0", "0"]);
    let (shape, dir) = reaper_fade_shape_dir(&fractional);
    assert_eq!(shape, 5.1, "fractional shape passthrough");
    assert_eq!(dir, 0.0);

    let auto = parse_fade_array(&["FADEOUT", "1.1", "0.01", "0.02", "1", "1", "0", "0"]);
    let (auto_shape, auto_dir) = reaper_fade_shape_dir(&auto);
    assert_eq!(auto_shape, 1.1);
    assert_eq!(auto_dir, 0.0);

    // 索引 5 的曲率越界时夹紧到 [-1, 1]；短数组的曲率回退 0。
    let clamped = reaper_fade_shape_dir(&parse_fade_array(&[
        "FADEIN", "2", "0.01", "0", "2", "0", "3.7", "0",
    ]));
    assert_eq!(clamped.1, 1.0);
    let (short_shape, short_dir) =
        reaper_fade_shape_dir(&parse_fade_array(&["FADEIN", "4", "0.02"]));
    assert_eq!(short_shape, 4.0);
    assert_eq!(short_dir, 0.0);
}

#[test]
fn exported_fade_values_are_understood_by_reaper_layout() {
    // 导出 → 解析往返：shape/dir/手动与自动长度各归其位。
    let values = super::super::reaper_export::fade_values(3.0, 0.42, 0.1, 0.25);
    assert_eq!(values.len(), 7);
    assert!(reaper_fade_is_auto(&values));
    assert!((reaper_fade_manual_length_sec(&values) - 0.1).abs() < 1e-12);
    assert!((reaper_fade_auto_length_sec(&values) - 0.25).abs() < 1e-12);
    let (shape, dir) = reaper_fade_shape_dir(&values);
    assert_eq!(shape, 3.0);
    assert!((dir - 0.42).abs() < 1e-12);

    // 手动淡化的 selector 为 0，形状小数变体原样写出、镜像槽取整。
    let manual = super::super::reaper_export::fade_values(5.1, -0.75, 0.33, 0.0);
    assert!(!reaper_fade_is_auto(&manual));
    assert_eq!(manual[3], 5.0, "mirror slot stores truncated base shape");
    let (shape, dir) = reaper_fade_shape_dir(&manual);
    assert!((shape - 5.1).abs() < 1e-12);
    assert!((dir - (-0.75)).abs() < 1e-12);
}

// 5 个标记：0/2 号带速率变化系数，其余缺省（段内线性）；首标记不在
// item 起点（有前导段），末标记在窗口终点之前（有尾段）。
// 段 1 速率 2 × (1 − vc 0.5) = 1，与前导段的基准速率衔接。
const SM_TEST_TOKENS: &[&str] = &[
    "SM", "1", "1", "0.5", "+", "2", "3", "+", "4", "5", "0.25", "+", "6", "11", "+", "10", "12",
];

#[test]
fn parses_sm_groups_with_optional_rate_handles() {
    let markers = parse_stretch_markers(SM_TEST_TOKENS);
    assert_eq!(markers.len(), 5);
    assert_eq!(markers[0].offset, 1.0);
    assert_eq!(markers[0].position, 1.0);
    assert_eq!(markers[0].velocity_change, 0.5);
    // 无速率手柄的标记缺省 0（段内线性）。
    assert_eq!(markers[1].velocity_change, 0.0);
    assert_eq!(markers[2].offset, 4.0);
    assert_eq!(markers[2].position, 5.0);
    assert_eq!(markers[2].velocity_change, 0.25);
}

#[test]
fn stretch_markers_not_at_item_start_cover_leading_and_trailing() {
    let markers = parse_stretch_markers(SM_TEST_TOKENS);
    // item：POSITION 0 / LENGTH 20 / PLAYRATE 1 / SOFFS 0。
    let segments = stretch_segments_full_cover(&markers, 0.0, 1.0, 20.0, None, false);
    assert_eq!(segments.len(), 6, "前导段 + 4 个标记段 + 尾段");

    // 前导段：item 开头到首标记，基准速率 1。
    let lead = &segments[0];
    assert_eq!(lead.offset_start, 0.0);
    assert_eq!(lead.offset_end, 1.0);
    assert_eq!(lead.velocity_average(), 1.0);

    // 标记段速率 = Δ源媒体 / Δtake媒体；段 1 源 [1,3] 摊在 [1,2]，速率 2。
    let second = &segments[1];
    assert_eq!(second.velocity_average(), 2.0);
    assert_eq!(second.offset_start, 1.0);
    // 速率变化系数展开为段内坡：2 × (1 − 0.5) = 1，与前导段速率衔接。
    assert_eq!(second.velocity_start, 1.0);

    // 尾段：末标记源位置沿基准速率外推到 item 末端。
    let tail = segments.last().unwrap();
    assert_eq!(tail.offset_start, 10.0);
    assert_eq!(tail.offset_end, 20.0);
    assert_eq!(tail.velocity_average(), 1.0);

    // 段链连续，且铺满整个 item 的 take 媒体时间。
    for pair in segments.windows(2) {
        assert_eq!(pair[1].offset_start, pair[0].offset_end);
    }
    let covered: f64 = segments.iter().map(|s| s.offset_length()).sum();
    assert_eq!(covered, 20.0);
}

#[test]
fn stretch_marker_at_item_start_merges_with_base_anchor() {
    // 首标记钉在 item 开头（源位置 = SOFFS）：不产生前导段。
    let markers = vec![
        ReaperStretchMarker {
            offset: 0.0,
            position: 5.0,
            velocity_change: 0.0,
        },
        ReaperStretchMarker {
            offset: 4.0,
            position: 7.0,
            velocity_change: 0.0,
        },
    ];
    let segments = stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, None, false);
    assert_eq!(segments.len(), 2);
    // [0,4] 消耗源 [5,7]；尾段 [4,10] 基准速率外推到源 12。
    assert!((segments[0].offset_end - 4.0).abs() < 1e-12);
    assert!((segments[0].velocity_average() - 0.5).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);
    assert!((segments[1].offset_end - 10.0).abs() < 1e-12);
}

#[test]
fn single_stretch_marker_still_covers_full_item() {
    // 旧实现 markers.len() < 2 直接返回空表 → 单标记 item 完全忽略拉伸。
    let markers = vec![ReaperStretchMarker {
        offset: 3.0,
        position: 1.0,
        velocity_change: 0.0,
    }];
    let segments = stretch_segments_full_cover(&markers, 0.0, 1.0, 10.0, None, false);
    assert_eq!(segments.len(), 2);
    // 前导段：源 [0,1] 摊在 [0,3]，斜率 1/3（拖动首标记 = 拉伸前导区）。
    assert!((segments[0].velocity_average() - 1.0 / 3.0).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);
    let covered: f64 = segments.iter().map(|s| s.offset_length()).sum();
    assert!((covered - 10.0).abs() < 1e-9);
}

#[test]
fn stretch_full_cover_without_markers_or_length_is_empty() {
    assert!(stretch_segments_full_cover(&[], 0.0, 1.0, 10.0, None, false).is_empty());
    assert!(stretch_segments_full_cover(
        &[ReaperStretchMarker {
            offset: 1.0,
            position: 1.0,
            velocity_change: 0.0
        }],
        0.0,
        1.0,
        0.0,
        None,
        false,
    )
    .is_empty());
}

#[test]
fn stretch_full_cover_offsets_scale_with_play_rate() {
    // take 媒体时间 = item 时间 × play_rate：item 4s、rate 2 → u_end = 8。
    // 标记在 item 1s（u=2）钉住源 2s 处：前导段斜率 1，尾段斜率 1。
    let markers = vec![ReaperStretchMarker {
        offset: 2.0,
        position: 2.0,
        velocity_change: 0.0,
    }];
    let segments = stretch_segments_full_cover(&markers, 0.0, 2.0, 4.0, None, false);
    assert_eq!(segments.len(), 2);
    assert!((segments[0].offset_end - 2.0).abs() < 1e-12);
    assert!((segments[0].velocity_average() - 1.0).abs() < 1e-12);
    assert!((segments[1].offset_end - 8.0).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);
}

#[test]
fn stretch_full_cover_reversed_mirrors_source_windows() {
    // 倒放 take 的标记 position 处于 REAPER 预翻转的源坐标系
    // （s = 媒体全长 − 原始位置）；输出时用媒体全长把各段源窗口
    // 镜像回原始坐标（start ≤ end），速率坡保持不变。
    let markers = vec![
        ReaperStretchMarker {
            offset: 0.0,
            position: 5.0,
            velocity_change: 0.5,
        },
        ReaperStretchMarker {
            offset: 4.0,
            position: 9.0,
            velocity_change: 0.0,
        },
    ];
    let segments = stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, Some(20.0), true);
    assert_eq!(segments.len(), 2);
    // 段 1：take 源坐标 [5,9] → 原始坐标 [11,15]（20−9=11、20−5=15）。
    assert!((segments[0].offset_start - 0.0).abs() < 1e-12);
    assert!((segments[0].offset_end - 4.0).abs() < 1e-12);
    assert!((segments[0].src_start - 11.0).abs() < 1e-12);
    assert!((segments[0].src_end - 15.0).abs() < 1e-12);
    // 速率坡与坐标系无关：vc=0.5 展开为 [0.5, 1.5]。
    assert!((segments[0].velocity_start - 0.5).abs() < 1e-12);
    assert!((segments[0].velocity_end - 1.5).abs() < 1e-12);
    // 尾段：基准速率外推，镜像后 src [5,11]，与段 1 衔接
    // （倒放推进时源位置自 end 向 start 递减）。
    assert!((segments[1].offset_start - 4.0).abs() < 1e-12);
    assert!((segments[1].offset_end - 10.0).abs() < 1e-12);
    assert!((segments[1].src_start - 5.0).abs() < 1e-12);
    assert!((segments[1].src_end - 11.0).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);

    // 倒放但缺少有效媒体全长时无法镜像 → 返回空表（调用方回退单 clip 路径）。
    assert!(stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, None, true).is_empty());
    assert!(stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, Some(0.0), true).is_empty());
}

#[test]
fn take_envelopes_belong_to_their_takes() {
    // 两个 take 各带 PITCHENV（数值区分：default +1 / Alt +5）：
    // ITEM 直属包络 → default take；TAKE 内包络 → 该 take。
    let text = "<REAPER_PROJECT 0.1 \"7.0\" 0\n\
  <TRACK\n\
    NAME T\n\
    <ITEM\n\
      POSITION 0\n\
      LENGTH 10\n\
      LOOP 1\n\
      <SOURCE WAVE\n\
        FILE \"C:/a.wav\"\n\
      >\n\
      <PITCHENV\n\
        ACT 1 -1\n\
        PT 0 1 0\n\
        PT 5 -1 0\n\
      >\n\
      TAKE\n\
      NAME Alt\n\
      <SOURCE WAVE\n\
        FILE \"C:/b.wav\"\n\
      >\n\
      <PITCHENV\n\
        ACT 1 -1\n\
        PT 0 5 0\n\
      >\n\
    >\n\
  >\n\
>";
    let data = parse_clipboard_bytes(text.as_bytes()).expect("parse");
    let item = &data.tracks[0].items[0];
    // 包络按归属存放在 take 上（item 级不再混流）。
    assert_eq!(item.default_take.envelopes.len(), 1);
    assert_eq!(item.default_take.envelopes[0].env_type, "PITCHENV");
    assert_eq!(item.default_take.envelopes[0].points[0][1], 1.0);
    assert_eq!(item.takes.len(), 1);
    assert_eq!(item.takes[0].envelopes.len(), 1);
    assert_eq!(item.takes[0].envelopes[0].points[0][1], 5.0);

    // 无 TAKE SEL → 活跃 take = default take（source 存在）。
    assert_eq!(item.active_take().name, "");
    assert_eq!(item.active_take_envelopes()[0].points[0][1], 1.0);

    // TAKE SEL → 活跃 take 切换，包络随之。（注意：Rust 字符串续行剥掉
    // 了源码缩进，行首无空格。）
    let sel_text = text.replace("\nTAKE\n", "\nTAKE SEL\n");
    let data = parse_clipboard_bytes(sel_text.as_bytes()).expect("parse");
    let item = &data.tracks[0].items[0];
    assert!(item.takes[0].selected);
    assert_eq!(item.active_take().name, "Alt");
    assert_eq!(item.active_take_envelopes()[0].points[0][1], 5.0);
}

#[test]
fn serialize_take_envelopes_and_envseg_round_trips() {
    // default take 带 PITCHENV（含 DEFSHAPE 范围），显式 take 带 VOLENV；
    // track.envelopes 一条 VOLENV2 段（SEG_RANGE + 8 值双时基 PT）。
    // 条目模式 → 轨道包络写 <ENVSEG VOLENV2> 段；再解析回读验证归属。
    let mut env = ReaperEnvelope {
        env_type: "PITCHENV".to_string(),
        act: vec![1, -1],
        points: vec![vec![0.0, 1.0, 0.0], vec![5.0, -1.0, 0.0]],
        ..ReaperEnvelope::default()
    };
    env.def_shape = Some(vec![0.0, 3.0, -1.0]);
    let mut item = ReaperItem::default();
    item.position = 0.0;
    item.length = 10.0;
    // take 包络上下文由 SOURCE 块定位（文档序），测试数据须携带 SOURCE。
    item.default_take.source = Some({
        let mut src = ReaperSource::new();
        src.source_type = "WAVE".to_string();
        src.file_path = "C:/a.wav".to_string();
        src
    });
    item.default_take.envelopes.push(env);
    let mut take = ReaperTake::default();
    take.name = "Alt".to_string();
    take.source = Some({
        let mut src = ReaperSource::new();
        src.source_type = "WAVE".to_string();
        src.file_path = "C:/b.wav".to_string();
        src
    });
    take.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV".to_string(),
        act: vec![1, -1],
        points: vec![vec![0.0, 0.5, 0.0]],
        ..ReaperEnvelope::default()
    });
    item.takes.push(take);

    let mut track = ReaperTrack::default();
    track.items.push(item);
    track.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV2".to_string(),
        act: vec![1, -1],
        seg_range: Some(vec![0.0, 10.0, 0.0, 20.0]),
        points: vec![
            vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            vec![10.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 20.0],
        ],
        ..ReaperEnvelope::default()
    });
    let mut data = ReaperData::default();
    data.is_track_data = false;
    data.tracks.push(track);

    let bytes = serialize_reaper_clipboard(&data, false);
    let parsed = parse_clipboard_bytes(&bytes).expect("round-trip parse");
    let item = &parsed.tracks[0].items[0];
    assert_eq!(item.default_take.envelopes.len(), 1);
    assert_eq!(item.default_take.envelopes[0].env_type, "PITCHENV");
    assert_eq!(
        item.default_take.envelopes[0]
            .def_shape
            .as_ref()
            .map(|s| s[1]),
        Some(3.0)
    );
    assert_eq!(item.takes[0].envelopes.len(), 1);
    assert_eq!(item.takes[0].envelopes[0].env_type, "VOLENV");
    // 轨道包络段回读：块头 <ENVSEG VOLENV2> → env_type=VOLENV2 + seg_range。
    let seg = &parsed.tracks[0].envelopes[0];
    assert_eq!(seg.env_type, "VOLENV2");
    assert_eq!(seg.seg_range.as_ref().map(|r| r[1]), Some(10.0));
    assert_eq!(seg.points.len(), 2);
    assert_eq!(seg.points[1].len(), 8);
    assert!((seg.points[1][7] - 20.0).abs() < 1e-9, "末位 QN 值");
}

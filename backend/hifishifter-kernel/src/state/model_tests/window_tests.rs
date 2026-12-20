use super::*;

/// Loop 音符放置：D == 窗口时与"窗口内相对偏移 + 镜像 + 周期平铺"的
/// 既有约定等价（fp=10ms、rate=1）。
#[test]
fn loop_note_placement_matches_window_semantics_when_cycle_equals_window() {
    // 窗口 [2, 6)，D = 窗口跨度 4s（纯 MIDI clip 场景）。
    let cycle = 4.0f64;
    let fwd_anchor = 2.0f64;
    // 倒放锚点传**原始** source_end（函数内部用 rem_euclid 归一），
    // 与音频路径约定一致 —— 不得在调用方预 clamp。
    let rev_anchor_end = 6.0f64;
    let fp = 10.0f64;

    // 正放：音符源位置 3.0~4.5 → 首现于消费 1.0s（= 帧 100）。
    let p =
        place_note_occurrence_frames(false, 1.0, fp, fwd_anchor, rev_anchor_end, cycle, 3.0, 4.5)
            .expect("valid placement");
    assert_eq!(p.first_start_frame, 100);
    assert_eq!(p.len_frames, 150);
    assert_eq!(p.cycle_frames, 400);

    // 倒放：(6−4.5) mod 4 = 1.5s（= 帧 150）—— 与窗口镜像语义等价。
    let p_rev =
        place_note_occurrence_frames(true, 1.0, fp, fwd_anchor, rev_anchor_end, cycle, 3.0, 4.5)
            .expect("valid placement");
    assert_eq!(p_rev.first_start_frame, 150);

    // 负锚点环绕：anchor=-1 对 D=4 → 首现于消费 1.0s（floor_mod(-1+u)）。
    let p_neg =
        place_note_occurrence_frames(false, 1.0, fp, -1.0, rev_anchor_end, cycle, -0.5, 0.5)
            .expect("valid placement");
    assert_eq!(p_neg.first_start_frame, 50);
}

/// 纯 MIDI（无媒体元数据）slip 窗口的倒放锚点不得被跨度 clamp 改写：
/// 窗口 [2,7] 的跨度是 5，若把 rev 锚点 clamp 成 min(7,5)=5，
/// 结束于 7s 的音符首现于 (5−7) mod 5 = 3s；正确行为是保持锚点 7 →
/// 首现于 0s（窗口 exclusive 末端即入口）。
#[test]
fn loop_placement_reversed_window_span_keeps_raw_source_end_anchor() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("M".into()),
            Some(0.0),
            Some(10.0),
            None,
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.reversed = true;
        clip.source_start_sec = 2.0;
        clip.source_end_sec = 7.0;
        // 无 duration_sec / duration_frames 元数据 → 周期退化为窗口跨度。
    }
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let p = place_note_occurrence_in_loop(clip, 6.0, 7.0, 10.0).expect("valid placement");
    assert_eq!(
        p.first_start_frame, 0,
        "note ending at window end is heard first"
    );
    assert_eq!(p.cycle_frames, 500);
}

/// Loop 音符放置：裁剪窗口（窗口 ≠ 媒体时长）时按媒体 D 的锚点回绕 ——
/// 与音频渲染 floor_mod(anchor ± u, D) 同相位。
#[test]
fn loop_note_placement_uses_media_cycle_for_trimmed_windows() {
    // 媒体 10s，窗口 [1, 3]；split 右段 start=3.5 > end=3.0（环绕窗口）。
    // 音频在消费 u 秒处播放 floor_mod(3.5 + u, 10)：
    //   u ∈ [0, 6.5) → 源 3.5~10；u ∈ [6.5, 10) → 源 0~3.5。
    let cycle = 10.0f64;
    let fwd_anchor = 3.5f64;
    let fp = 10.0f64;

    // 音符源 8.0~9.5：出现在 u = 4.5s（帧 450），每 10s 重复一次。
    let p = place_note_occurrence_frames(false, 1.0, fp, fwd_anchor, 9.9, cycle, 8.0, 9.5)
        .expect("valid placement");
    assert_eq!(p.first_start_frame, 450);
    assert_eq!(p.cycle_frames, 1000);

    // 音符源 1.0~2.0：环绕后首现于 u = floor_mod(1−3.5, 10) = 7.5s（帧 750）。
    let p2 = place_note_occurrence_frames(false, 1.0, fp, fwd_anchor, 9.9, cycle, 1.0, 2.0)
        .expect("valid placement");
    assert_eq!(p2.first_start_frame, 750);

    // 倒放锚点末端 min(source_end=3.0, D)：音符源 1.0~2.0 首现于
    // w = 3.0 − 2.0 = 1.0s（帧 100）。
    let pr = place_note_occurrence_frames(true, 1.0, fp, fwd_anchor, 3.0, cycle, 1.0, 2.0)
        .expect("valid placement");
    assert_eq!(pr.first_start_frame, 100);
}

/// Loop 平铺必须包含**上一圈溢回**的那一段：源位置落在音符内部就发声
/// （与试听 `note_age` 同一判据）。
///
/// 现场：一条 Loop 片段（周期 = 内容长度 20 s、放置 20 s）左缘向右修剪 0.3 s。
/// 相位随之回绕到 ~19.7 s —— 越过片段末端。旧实现据此**什么都不写**，于是"刚被
/// 越过"的那几枚音符整块从渲染 / 导出里消失，而试听里它们的年龄仍是 0.22 s，
/// 照常在响。
#[test]
fn loop_note_write_ranges_include_the_tail_wrapped_in_from_the_previous_cycle() {
    let cycle = 20.0f64;
    let fp = 5.0f64;
    // 修剪后：锚点 0.3，音符源 0.08~20。
    let p = place_note_occurrence_frames(false, 1.0, fp, 0.3, 20.0, cycle, 0.08, 20.0)
        .expect("valid placement");
    assert_eq!(p.first_start_frame, 3956, "相位回绕到周期末端");
    assert_eq!(p.cycle_frames, 4000);

    // 片段放置 19.7 s = 3940 帧：唯一可见区间是整条片段（上一圈的尾音）。
    let ranges: Vec<(usize, usize)> = p.write_ranges(3940).collect();
    assert_eq!(ranges, vec![(0, 3940)]);

    // 更长的片段：先铺上一圈的尾音，再铺这一圈与下一圈的起点（末端裁到片段长）。
    let ranges: Vec<(usize, usize)> = p.write_ranges(8000).collect();
    assert_eq!(ranges, vec![(0, 3940), (3956, 7940), (7956, 8000)]);

    // 不越过周期时没有溢回：区间就是"从相位开始"。
    let plain = place_note_occurrence_frames(false, 1.0, fp, 0.0, 20.0, cycle, 1.0, 2.0)
        .expect("valid placement");
    assert_eq!(
        plain.write_ranges(4000).collect::<Vec<_>>(),
        vec![(200, 400)]
    );
}

#[test]
fn clip_loop_cycle_span_prefers_media_duration_and_falls_back_to_window() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(12.0),
            None,
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        // 无媒体元数据：退化为窗口跨度。
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
    }
    let span_window = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        clip_loop_cycle_span_sec(clip)
    };
    assert!((span_window.unwrap() - 4.0).abs() < 1e-9);

    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 有媒体元数据：取媒体总时长（与音频整文件回绕一致）。
        clip.duration_sec = Some(10.0);
    }
    let span_media = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        clip_loop_cycle_span_sec(clip)
    };
    assert!((span_media.unwrap() - 10.0).abs() < 1e-9);

    // 未启用 Loop：None。
    let span_off = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip_loop_cycle_span_sec(clip)
    };
    assert!(span_off.is_none());
}

/// 消费窗口模型：正放锚定 ss、倒放锚定 se —— 倒放的 ss 不参与消费数学，
/// 域外窗口（se>D / 窗口下探 <0）由方向性前导静音表达。
#[test]
fn playback_window_and_leading_silence_directional() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(Some(track_id), Some("W".into()), Some(0.0), Some(4.0), None)
        .clone();
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_start_sec = 2.0;
        c.source_end_sec = 6.0;
        c.duration_sec = Some(10.0);
        c.playback_rate = 1.0;
        // add_clip 按进程级默认（loop_new_clips_default）开启 Loop；
        // 本测试考察的是**非 Loop** 消费窗口/前导静音模型，须显式关闭
        // （末尾 Loop 分支会再显式置 true）。否则前导静音恒为 0、
        // 倒放窗口断言走锚点分支 —— 与被测语义无关地失败。
        c.loop_enabled = false;
    }
    fn read<'a>(tl: &'a TimelineState, cid: &str) -> &'a super::Clip {
        tl.clips.iter().find(|c| c.id == cid).unwrap()
    }

    // 正放：win=[ss, ss+len·r)。
    let (ws, we) = clip_playback_window_sec(read(&tl, &clip_id));
    assert!((ws - 2.0).abs() < 1e-9 && (we - 6.0).abs() < 1e-9);
    // 正放 ss<0 → 前导静音。
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_start_sec = -1.0;
    }
    assert!((clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)) - 1.0).abs() < 1e-9);

    // 倒放：win=[se−len·r, se)，ss 完全不参与（即使为负/陈旧）。
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.reversed = true;
        c.source_start_sec = -99.0; // 历史字段：不得影响窗口
        c.source_end_sec = 6.0;
    }
    let (ws, we) = clip_playback_window_sec(read(&tl, &clip_id));
    assert!((ws - 2.0).abs() < 1e-9 && (we - 6.0).abs() < 1e-9);
    // 倒放窗口在媒体内 → 无前导静音；ss<0 是尾部静音，不产生前导静音。
    assert!(clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)).abs() < 1e-12);

    // 倒放 se 越过媒体末端（trim_left 延伸/split 过渡可达）→ 前导静音。
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_end_sec = 12.0;
    }
    let (ws, we) = clip_playback_window_sec(read(&tl, &clip_id));
    assert!((ws - 8.0).abs() < 1e-9 && (we - 12.0).abs() < 1e-9);
    assert!((clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)) - 2.0).abs() < 1e-9);

    // Loop：恒无前导静音；窗口原样返回（调用方走锚点回绕分支）。
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.loop_enabled = true;
        c.source_start_sec = -5.0;
    }
    assert!(clip_leading_silence_sec(read(&tl, &clip_id), Some(10.0)).abs() < 1e-12);

    // trim 窗口重定向：非 Loop 倒放传 [se−len·r, se]，其余透传。
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.loop_enabled = false;
    }
    let (ts, te) = clip_pitch_trim_window_sec(read(&tl, &clip_id));
    assert!((ts - 8.0).abs() < 1e-9 && (te - 12.0).abs() < 1e-9);
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.reversed = false;
        c.source_start_sec = 3.0;
        c.source_end_sec = 7.0;
    }
    let (ts, te) = clip_pitch_trim_window_sec(read(&tl, &clip_id));
    assert!((ts - 3.0).abs() < 1e-9 && (te - 7.0).abs() < 1e-9);
}

/// 加载期规范化：存储字段 == 消费窗口（正放派生终点、倒放派生起点、
/// Loop 不触碰）。
#[test]
fn normalize_nonloop_source_window_matches_consumed_window() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    fn mk(tl: &mut TimelineState, track_id: &str, rev: bool) -> String {
        let id = tl.add_clip(
            Some(track_id.to_string()),
            Some("N".into()),
            Some(0.0),
            Some(3.0),
            None,
        );
        {
            let c = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
            c.reversed = rev;
            c.loop_enabled = false;
            c.playback_rate = 1.0;
        }
        id
    }
    let fwd_id = mk(&mut tl, &track_id, false);
    let rev_id = mk(&mut tl, &track_id, true);
    {
        let c = tl.clips.iter_mut().find(|c| c.id == fwd_id).unwrap();
        c.source_start_sec = 2.0;
        c.source_end_sec = 99.0; // 陈旧值
    }
    {
        let c = tl.clips.iter_mut().find(|c| c.id == rev_id).unwrap();
        c.source_start_sec = 99.0; // 陈旧值
        c.source_end_sec = -1.5; // 媒体下方静音段（合法）
    }
    let mut fwd = tl.clips.iter().find(|c| c.id == fwd_id).unwrap().clone();
    normalize_nonloop_source_window(&mut fwd);
    assert!(
        (fwd.source_end_sec - 5.0).abs() < 1e-9,
        "forward end derives from start+len"
    );
    assert!((fwd.source_start_sec - 2.0).abs() < 1e-9);

    let mut rev = tl.clips.iter().find(|c| c.id == rev_id).unwrap().clone();
    normalize_nonloop_source_window(&mut rev);
    assert!(
        (rev.source_start_sec - (-4.5)).abs() < 1e-9,
        "reversed start derives from end−len"
    );
    assert!(
        (rev.source_end_sec - (-1.5)).abs() < 1e-9,
        "negative anchor preserved"
    );

    // Loop：字段承载锚点相位，规范化不得触碰。
    let mut lp = rev.clone();
    lp.loop_enabled = true;
    lp.source_start_sec = -77.0;
    normalize_nonloop_source_window(&mut lp);
    assert!((lp.source_start_sec - (-77.0)).abs() < 1e-12);
}

#[test]
fn render_scale_signature_ignores_non_scale_tempo_map_changes() {
    let base = TimelineState::default();
    let no_map = base.render_scale_signature();

    let initial = TempoPointData {
        id: "initial".to_string(),
        position_sec: 0.0,
        bpm: 120.0,
        numerator: Some(4),
        denominator: Some(4),
        scale: Some(TempoScaleData {
            key: Some("C".to_string()),
            name: None,
            notes: Some(base.project_scale_notes.clone()),
        }),
    };

    // 仅创建“初始点 = 工程基准”的 Tempo Map：实际生效音阶不变。
    let mut initial_only = base.clone();
    initial_only.tempo_map = Some(vec![initial.clone()]);
    assert_eq!(no_map, initial_only.render_scale_signature());

    // 只有 BPM / 拍号变化、没有音阶变化的变化点：实际生效音阶不变。
    let mut tempo_only = base.clone();
    tempo_only.tempo_map = Some(vec![
        initial.clone(),
        TempoPointData {
            id: "tempo".to_string(),
            position_sec: 5.0,
            bpm: 90.0,
            numerator: Some(3),
            denominator: Some(4),
            scale: None,
        },
    ]);
    assert_eq!(no_map, tempo_only.render_scale_signature());

    let scale_at = |sec: f64, key: &str| TempoPointData {
        id: format!("scale_{sec}"),
        position_sec: sec,
        bpm: 120.0,
        numerator: Some(4),
        denominator: Some(4),
        scale: Some(TempoScaleData {
            key: Some(key.to_string()),
            name: None,
            notes: None,
        }),
    };

    // 添加真正的音阶变化点：签名必须改变。
    let mut scaled = base.clone();
    scaled.tempo_map = Some(vec![initial.clone(), scale_at(5.0, "G")]);
    let scaled_sig = scaled.render_scale_signature();
    assert_ne!(no_map, scaled_sig);

    // 挪动真正的音阶变化点：签名必须改变。
    let mut moved = base.clone();
    moved.tempo_map = Some(vec![initial.clone(), scale_at(6.0, "G")]);
    assert_ne!(scaled_sig, moved.render_scale_signature());

    // 清除 Tempo Map：回到工程基准签名。
    let mut cleared = scaled.clone();
    cleared.tempo_map = None;
    assert_eq!(no_map, cleared.render_scale_signature());
}

#[test]
fn tempo_map_normalize_materializes_initial_time_signature() {
    let mut timeline = TimelineState::default();
    timeline.bpm = 150.0;
    timeline.tempo_map = Some(vec![
        TempoPointData {
            id: "a".to_string(),
            position_sec: 0.0,
            bpm: 120.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
        TempoPointData {
            id: "b".to_string(),
            position_sec: 2.0,
            bpm: 120.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
        TempoPointData {
            id: "c".to_string(),
            position_sec: 4.0,
            bpm: 120.0,
            numerator: Some(6),
            denominator: Some(8),
            scale: None,
        },
    ]);
    timeline.normalize_tempo_map();
    let points = timeline.tempo_map.as_ref().unwrap();
    // 初始点必须显式携带拍号（工程基准记录不存在“之前”可跟随）。
    assert_eq!(points[0].numerator, Some(4));
    assert_eq!(points[0].denominator, Some(4));
    // 其它点保持“跟随之前的拍号”。
    assert_eq!(points[1].numerator, None);
    assert_eq!(points[1].denominator, None);
    // 生效拍号解析：跟随点解析为 4/4，显式点解析为 6/8。
    assert_eq!(
        TimelineState::effective_time_signature_at(points, 1),
        (4, 4)
    );
    assert_eq!(
        TimelineState::effective_time_signature_at(points, 2),
        (6, 8)
    );
}

// ─── 源窗口不变量（第二轮）───────────────────────────────────────────────────
//
// 崩溃现场唯一稳定复现的状态破坏是"Slip 一次就把 115 秒 MIDI Take 的窗口塌成
// 零宽"。零跨度是所有 Loop / 回绕 / 平铺数学的周期来源，归零之后代价放大
// 23 042 倍 —— 所以它必须在**两侧**都被拒绝，并且历史数据必须被修好。

/// 造一条可以自由改窗口的片段。
fn clip_with_window(length_sec: f64, rate: f32) -> Clip {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("W".into()),
            Some(0.0),
            Some(length_sec),
            None,
        )
        .clone();
    let mut clip = tl.clips.iter().find(|c| c.id == clip_id).cloned().unwrap();
    clip.playback_rate = rate;
    clip
}

#[test]
fn normalize_source_window_repairs_a_collapsed_forward_window() {
    let mut clip = clip_with_window(115.211, 1.0);
    clip.source_start_sec = 99.211;
    clip.source_end_sec = 99.211;
    assert!(
        clip.normalize_source_window(),
        "collapsed window must be repaired"
    );
    assert!((clip.source_start_sec - 99.211).abs() < 1e-9);
    // 正放：终点 = 起点 + 长度 × 速率。
    assert!((clip.source_end_sec - (99.211 + 115.211)).abs() < 1e-6);
}

#[test]
fn normalize_source_window_uses_one_cycle_for_a_collapsed_loop_window() {
    let mut clip = clip_with_window(115.211, 1.0);
    clip.loop_enabled = true;
    // 纯 MIDI 内容时长 = 4 s（Loop 的回绕周期）。
    clip.duration_sec = Some(4.0);
    clip.source_start_sec = 3.0;
    clip.source_end_sec = 3.0;
    assert!(clip.normalize_source_window());
    assert!((clip.source_end_sec - 7.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_leaves_a_healthy_anchor_alone() {
    /*
     * Loop / 倒放的 `source_end_sec` 是**独立锚点**：它与"起点 + 长度 × 速率"
     * 不相等是合法且必要的。无条件按派生公式重写会把锚点语义整条抹掉。
     */
    let mut clip = clip_with_window(4.0, 1.0);
    clip.loop_enabled = true;
    clip.duration_sec = Some(10.0);
    clip.source_start_sec = 2.0;
    clip.source_end_sec = 7.0; // 跨度 5，而长度 × 速率 = 4 —— 合法。
    assert!(
        !clip.normalize_source_window(),
        "a healthy window must not be touched"
    );
    assert!((clip.source_start_sec - 2.0).abs() < 1e-9);
    assert!((clip.source_end_sec - 7.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_repairs_a_non_finite_end() {
    let mut clip = clip_with_window(4.0, 2.0);
    clip.source_start_sec = -3.0;
    clip.source_end_sec = f64::NAN;
    assert!(clip.normalize_source_window());
    assert!((clip.source_start_sec + 3.0).abs() < 1e-9);
    // 跨度 = 长度 × 速率 = 8。
    assert!((clip.source_end_sec - 5.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_clears_a_degenerate_loop_period() {
    let mut clip = clip_with_window(4.0, 1.0);
    clip.loop_enabled = true;
    clip.source_start_sec = 0.0;
    clip.source_end_sec = 4.0;
    clip.loop_period_sec = Some(1e-7);
    assert!(
        clip.normalize_source_window(),
        "a sub-frame loop period must be cleared"
    );
    assert_eq!(
        clip.loop_period_sec, None,
        "the degenerate period must not survive"
    );
    // 窗口本身健康：不能被顺手改写（Loop 的终点是独立锚点）。
    assert!(clip.source_start_sec.abs() < 1e-9);
    assert!((clip.source_end_sec - 4.0).abs() < 1e-9);
}

#[test]
fn normalize_source_window_keeps_a_healthy_loop_period() {
    let mut clip = clip_with_window(4.0, 1.0);
    clip.loop_enabled = true;
    clip.source_start_sec = 0.0;
    clip.source_end_sec = 4.0;
    clip.loop_period_sec = Some(2.27);
    assert!(!clip.normalize_source_window());
    assert_eq!(clip.loop_period_sec, Some(2.27));
}

#[test]
fn normalize_source_window_repairs_an_inside_out_loop_window() {
    /*
     * 现场记录里的真实片段：`window=[-54.855,-170.066) span=-115.211 loop=true`。
     * 旧守卫只看 `|end − start|`，内翻的绝对值是正的，于是被当成健康放行 ——
     * 而回绕数学随后整体反向，前端按「每音符 ceil(跨度/周期) 块」展开时爆掉。
     */
    let mut clip = clip_with_window(257.711, 1.0);
    clip.loop_enabled = true;
    clip.duration_sec = Some(115.211);
    clip.source_start_sec = -54.855;
    clip.source_end_sec = -170.066;
    assert!(
        clip.normalize_source_window(),
        "an inside-out loop window must be repaired"
    );
    assert!((clip.source_start_sec + 54.855).abs() < 1e-9);
    // 用一个完整回绕周期把窗口翻回正向。
    assert!((clip.source_end_sec - (-54.855 + 115.211)).abs() < 1e-6);
}

#[test]
fn normalize_clip_source_windows_reports_how_many_it_fixed() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    for index in 0..3 {
        let clip_id = tl
            .add_clip(
                Some(track_id.clone()),
                Some(format!("C{index}")),
                Some(index as f64),
                Some(4.0),
                None,
            )
            .clone();
        if index < 2 {
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            clip.source_start_sec = 1.0;
            clip.source_end_sec = 1.0;
        }
    }
    assert_eq!(tl.normalize_clip_source_windows(), 2);
    for clip in &tl.clips {
        assert!((clip.source_end_sec - clip.source_start_sec).abs() > 1e-9);
    }
    // 幂等：再跑一次什么都不用修。
    assert_eq!(tl.normalize_clip_source_windows(), 0);
}

// ─── 退化周期（D-11 / E-2）───────────────────────────────────────────────────

/// 周期小到不足一帧时必须**拒绝平铺**，而不是 `max(1)` 兜底。
///
/// 【为什么这条比"能跑通"重要】`max(1)` 把一个非法状态变成了一个看起来完全
/// 合法的 1 帧周期，于是下游 `while cycle_offset < total_frames` 会转
/// `total_frames` 轮 —— 一条 115 秒片段（23 042 帧）乘以音符数就是天文数字，
/// 而日志里一个异常都没有。返回 None 让调用方走非循环路径。
#[test]
fn place_note_occurrence_refuses_a_cycle_shorter_than_one_frame() {
    // fp = 5 ms、rate = 1：1e-9 秒的周期换算成帧是 0。
    let placement = place_note_occurrence_frames(false, 1.0, 5.0, 0.0, 0.0, 2e-9, 0.0, 0.5);
    assert!(
        placement.is_none(),
        "a sub-frame cycle must not become a 1-frame cycle"
    );
}

#[test]
fn place_note_occurrence_still_tiles_a_representable_cycle() {
    // fp = 5 ms、rate = 1：50 ms 的周期 = 10 帧，可以平铺。
    let placement = place_note_occurrence_frames(false, 1.0, 5.0, 0.0, 0.0, 0.05, 0.0, 0.01)
        .expect("a representable cycle still tiles");
    assert_eq!(placement.cycle_frames, 10);
}

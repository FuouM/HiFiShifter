use super::*;

/// 验证"锁定参数线"移动剪辑时，pitch / tension / 自动化曲线（extra curves）
/// 都必须搬运到新位置，旧位置恢复默认。
#[test]
fn move_clips_linked_params_carry_all_curves() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("MoveLinked".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // 构造：用户编辑过的 pitch、非默认 tension、非默认 volume 自动化曲线。
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let frames = (2.0f64 * 1000.0 / 5.0).ceil() as usize; // 2s @ 5ms = 400 帧
        for i in 0..frames {
            entry.pitch_edit[i] = 60.0 + (i as f32) * 0.1;
            entry.tension_edit[i] = 10.0 + (i as f32) * 0.05;
        }
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.8; frames]);
        entry.pitch_edit_user_modified = true;
    }

    // 向右移动 1 秒（锁定参数线开启）。
    tl.move_clips(
        &[MoveClipPayload {
            clip_id: clip_id.clone(),
            start_sec: 1.0,
            track_id: None,
            ..Default::default()
        }],
        true,
    );

    let fp = 5.0f64;
    let old_start = 0.0f64;
    let new_start = 1.0f64;
    let frames = (2.0 * 1000.0 / fp).ceil() as usize;
    let old_idx = (old_start * 1000.0 / fp) as usize; // 0
    let new_idx = (new_start * 1000.0 / fp) as usize; // 200

    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();

    // 新范围：pitch / tension / volume 都应搬运到位。
    assert!(
        (entry.pitch_edit[new_idx] - 60.0).abs() < 1e-4,
        "pitch must follow the clip, got {}",
        entry.pitch_edit[new_idx]
    );
    assert!(
        (entry.tension_edit[new_idx] - 10.0).abs() < 1e-4,
        "tension must follow the clip, got {}",
        entry.tension_edit[new_idx]
    );
    let volume = entry
        .extra_curves
        .get("volume")
        .expect("volume curve must exist");
    assert!(
        (volume[new_idx] - 0.8).abs() < 1e-4,
        "volume curve must follow the clip, got {}",
        volume[new_idx]
    );

    // 旧范围：应恢复默认（tension=0、volume 默认值；pitch 在用户编辑过时被清 0）。
    assert!(
        entry.pitch_edit[old_idx] == 0.0,
        "vacated pitch range must be cleared, got {}",
        entry.pitch_edit[old_idx]
    );
    assert!(
        entry.tension_edit[old_idx] == 0.0,
        "vacated tension range must be cleared, got {}",
        entry.tension_edit[old_idx]
    );
    assert!(
        (volume[old_idx] - 1.0).abs() < 1e-4,
        "vacated volume range must be restored to default 1.0, got {}",
        volume[old_idx]
    );

    let _ = frames;
}

/// **锁定参数线移动**：曲线必须落在新片段**自己**的帧窗口上，旧位置不能留残渣。
///
/// 【回归对象】抽取 / 写回 / 清空都用 `floor`+`ceil`，而组装写原线用 `round`+`round`。
/// 起点小数部分 ≥ 0.5 时窗口整体早一帧：开头多带一帧邻居、**末尾漏掉片段自己的
/// 最后一帧**；清空窗口的终点又可能比片段末帧少一帧，旧位置留下残渣。
/// 抽取与写回的 `floor` 曾经互相抵消，所以这个缺陷只在"末帧丢失 + 旧位置残渣"
/// 这两处露头 —— 更难被当成"差一帧"来发现。
#[test]
fn move_clips_linked_params_land_on_the_fractional_clip_window() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    // 0.0026 s × 200 = 0.52 ⇒ 片段的第 0 帧在工程帧 1（`floor` 会给 0）。
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("FractionalMove".into()),
        Some(0.0026),
        Some(1.0),
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    let (old_start, old_end) = crate::frame_grid::clip_frame_window(0.0026, 1.0, 5.0);
    assert_eq!((old_start, old_end), (1, 201), "夹具前提");
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        if entry.pitch_edit.len() < old_end {
            entry.pitch_edit.resize(old_end, 0.0);
        }
        for frame in old_start..old_end {
            entry.pitch_edit[frame] = 64.0;
        }
        entry.pitch_edit_user_modified = true;
    }

    // 2.0026 s × 200 = 400.52 ⇒ 新窗口起点是工程帧 401。
    let new_start_sec = 2.0026;
    tl.move_clips(
        &[MoveClipPayload {
            clip_id,
            start_sec: new_start_sec,
            track_id: None,
            ..Default::default()
        }],
        true,
    );

    let (new_start, new_end) = crate::frame_grid::clip_frame_window(new_start_sec, 1.0, 5.0);
    assert_eq!((new_start, new_end), (401, 601), "夹具前提");
    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();
    assert!(
        (entry.pitch_edit[new_start] - 64.0).abs() < 1e-4,
        "曲线必须落在新片段自己的首帧 {new_start}，实际 {}",
        entry.pitch_edit[new_start]
    );
    assert!(
        entry.pitch_edit[new_start - 1] <= 0.0,
        "新窗口之前不得有值（早一帧 ⇒ 开头多写一帧邻居的数据）"
    );
    assert!(
        (entry.pitch_edit[new_end - 1] - 64.0).abs() < 1e-4,
        "片段自己的最后一帧必须跟着走（旧窗口比片段早一帧时会漏掉它），实际 {}",
        entry.pitch_edit[new_end - 1]
    );
    for frame in old_start..old_end {
        assert!(
            entry.pitch_edit[frame] <= 0.0,
            "旧窗口第 {frame} 帧没清干净（残渣）"
        );
    }
}

/// 验证"锁定参数线"拉伸剪辑时，pitch / tension / 自动化曲线都被时域映射
/// 到新范围，且旧范围中不再被新范围覆盖的帧恢复为参考值。
/// 回归背景：旧前端实现只映射 pitch+tension，其余自动化曲线遗留在旧位置。
#[test]
fn stretch_linked_params_maps_all_curves() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let _clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("StretchLinked".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // 在 1~3s（帧 200..600）写入非默认曲线：pitch=60+0.1i、tension=10、volume=0.8。
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let start_f = 200usize;
        for i in 0..400usize {
            entry.pitch_edit[start_f + i] = 60.0 + (i as f32) * 0.1;
            entry.tension_edit[start_f + i] = 10.0;
        }
        let mut volume = vec![1.0f32; entry.pitch_edit.len()];
        for value in &mut volume[start_f..start_f + 400] {
            *value = 0.8;
        }
        entry.extra_curves.insert("volume".to_string(), volume);
        entry.pitch_edit_user_modified = true;
    }

    // 拉伸并左移：[1.0s, 3.0s) → [0.0s, 1.0s)。
    tl.stretch_linked_params_in_root_range(
        &root_track_id,
        &[StretchLinkedRangeSec {
            old_start_sec: 1.0,
            old_length_sec: 2.0,
            new_start_sec: 0.0,
            new_length_sec: 1.0,
        }],
    );

    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();
    // 新范围帧 0..200 应有映射后的值；旧范围帧 200..600 中不再被覆盖的
    // 部分应恢复参考值（tension→0、volume→1.0、pitch→pitch_orig=0）。
    assert!(
        (entry.tension_edit[0] - 10.0).abs() < 1e-4
            && (entry.tension_edit[100] - 10.0).abs() < 1e-4,
        "tension must follow the stretched clip"
    );
    assert!(
        entry.tension_edit[250] == 0.0,
        "vacated tension range must be reset, got {}",
        entry.tension_edit[250]
    );

    let volume = entry
        .extra_curves
        .get("volume")
        .expect("volume curve must exist");
    assert!(
        (volume[0] - 0.8).abs() < 1e-4 && (volume[100] - 0.8).abs() < 1e-4,
        "volume curve must follow the stretched clip"
    );
    assert!(
        (volume[250] - 1.0).abs() < 1e-4,
        "vacated volume range must be restored to default, got {}",
        volume[250]
    );

    assert!(
        (entry.pitch_edit[0] - 60.0).abs() < 1e-4,
        "pitch must follow the stretched clip, got {}",
        entry.pitch_edit[0]
    );
    assert!(
        entry.pitch_edit[250] == 0.0,
        "vacated pitch range must be restored to orig, got {}",
        entry.pitch_edit[250]
    );
    assert!(
        entry.pitch_edit_user_modified,
        "mapped pitch edits must keep the user-modified flag"
    );

    // 没有数据的参数不应被映射过程物化出来。
    assert!(
        !entry.extra_curves.contains_key("breath_gain"),
        "stretch mapping must not materialize curves for untouched params"
    );
}

/// ★ 回归：拉伸**不得把 `dyn` 的未画帧物化成显式目标电平**。
///
/// 症状（用户报告）：拉伸拖拽期间波形正常，**松手后反而崩溃**。原因是提交时
/// `stretch_linked_params_in_root_range` 用通用线性重采样处理 `dyn`，在
/// 「沿用原声」哨兵（−1）与相邻真实目标之间插出一串中间值；落进 `(0, 目标)`
/// 的那些被增益语义当成显式目标 ⇒ 该段被压成静音。因为写的是持久状态，
/// 撤销前不会恢复。
#[test]
fn stretch_linked_params_keeps_dyn_sentinels_unset() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track_id.clone()),
        Some("DynStretch".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // 1~3s（帧 200..600）里只在 [300, 500) 画了 0.6，其余全未画。
    const DRAWN: f32 = 0.6;
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let len = entry.pitch_edit.len();
        let mut dyn_curve = vec![crate::renderer::common_params::DYN_FOLLOW_ORIG; len];
        for value in &mut dyn_curve[300..500] {
            *value = DRAWN;
        }
        entry.extra_curves.insert("dyn".to_string(), dyn_curve);
    }

    // 压缩一半：[1.0s, 3.0s) → [1.0s, 2.0s)。
    tl.stretch_linked_params_in_root_range(
        &root_track_id,
        &[StretchLinkedRangeSec {
            old_start_sec: 1.0,
            old_length_sec: 2.0,
            new_start_sec: 1.0,
            new_length_sec: 1.0,
        }],
    );

    let curve = tl
        .params_by_root_track
        .get(&root_track_id)
        .unwrap()
        .extra_curves
        .get("dyn")
        .expect("dyn curve must exist");
    for (idx, &value) in curve.iter().enumerate() {
        assert!(
            value == crate::renderer::common_params::DYN_FOLLOW_ORIG
                || (value - DRAWN).abs() < 1e-4,
            "frame {idx}: 拉伸把未画帧物化成了显式目标电平 {value} \
             （跨哨兵插值的中间值）—— 这正是「松手后响度崩溃」的根因"
        );
    }
    // 已画的段落仍应被搬到新范围里（修复不能变成"整条曲线不动"）。
    assert!(
        curve[..400].iter().any(|&v| (v - DRAWN).abs() < 1e-4),
        "已画段落必须仍然被重采样进新范围"
    );
}

/// 拉伸**已画满**的 `dyn` 曲线时，走的是常规线性插值（与其它 extra 曲线同口径）。
///
/// 与上一条互为回归守护：只做"不跨哨兵"而不做插值会让曲线变成阶梯。
#[test]
fn stretch_linked_params_interpolates_drawn_dyn_curve() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track_id.clone()),
        Some("DynRamp".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // 在 clip 范围 [200, 600) 上画一条 0.2 → 1.0 的斜坡，范围外平延。全部是显式值
    //（无哨兵），从而"两端都是显式 ⇒ 仍然线性插值"这一条能被真正检验。
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let len = entry.pitch_edit.len();
        let mut dyn_curve = vec![0.2f32; len];
        for (i, value) in dyn_curve.iter_mut().enumerate() {
            let t = ((i as f32) - 200.0) / 400.0;
            *value = 0.2 + 0.8 * t.clamp(0.0, 1.0);
        }
        entry.extra_curves.insert("dyn".to_string(), dyn_curve);
    }

    tl.stretch_linked_params_in_root_range(
        &root_track_id,
        &[StretchLinkedRangeSec {
            old_start_sec: 1.0,
            old_length_sec: 2.0,
            new_start_sec: 1.0,
            new_length_sec: 1.0,
        }],
    );

    let curve = tl
        .params_by_root_track
        .get(&root_track_id)
        .unwrap()
        .extra_curves
        .get("dyn")
        .unwrap();
    // 单调不减（插值未制造折点），且首尾仍落在原斜坡上。
    for pair in curve[200..400].windows(2) {
        assert!(pair[1] + 1e-5 >= pair[0], "已画曲线必须保持单调");
    }
    assert!((curve[200] - 0.2).abs() < 0.02, "got {}", curve[200]);
    assert!((curve[399] - 1.0).abs() < 0.03, "got {}", curve[399]);
}

/// 跨根轨道移动：曲线必须从旧 root 搬到新 root（旧 root 恢复默认）。
#[test]
fn move_clips_linked_params_cross_root_track() {
    let mut tl = TimelineState::default();
    let track_a = tl.tracks[0].id.clone();
    let track_b = tl.add_track(Some("B".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_a.clone()),
        Some("CrossRoot".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );

    let root_a = tl.resolve_root_track_id(&track_a).unwrap();
    let root_b = tl.resolve_root_track_id(&track_b).unwrap();
    tl.ensure_params_for_root(&root_a);
    {
        let entry = tl.params_by_root_track.get_mut(&root_a).unwrap();
        for i in 0..400usize {
            entry.tension_edit[i] = 10.0;
        }
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.8; 400]);
    }

    tl.move_clips(
        &[MoveClipPayload {
            clip_id: clip_id.clone(),
            start_sec: 0.0,
            track_id: Some(track_b.clone()),
            ..Default::default()
        }],
        true,
    );

    let entry_a = tl.params_by_root_track.get(&root_a).unwrap();
    let entry_b = tl.params_by_root_track.get(&root_b).unwrap();
    assert!(
        (entry_b.tension_edit[0] - 10.0).abs() < 1e-4,
        "tension must follow the clip to the new root track"
    );
    assert!(
        (entry_b
            .extra_curves
            .get("volume")
            .expect("volume must exist on new root")[0]
            - 0.8)
            .abs()
            < 1e-4,
        "volume must follow the clip to the new root track"
    );
    assert!(
        entry_a.tension_edit[0] == 0.0,
        "old root range must be cleared after cross-root move"
    );
}

/// 拖拽复制（copyLinkedParams）：副本必须携带全部曲线，且不影响源曲线。
#[test]
fn duplicate_clips_bulk_copies_all_linked_curves() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("DupLinked".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let root = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root);
    {
        let entry = tl.params_by_root_track.get_mut(&root).unwrap();
        for i in 0..400usize {
            entry.tension_edit[i] = 10.0;
        }
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.8; 400]);
    }

    let created = tl.duplicate_clips_bulk(&DuplicateClipsBulkPayload {
        source_clip_ids: vec![clip_id],
        delta_sec: 3.0,
        track_mode: DuplicateClipsTrackMode::SameTrack,
        copy_linked_params: true,
        select_created_clips: true,
        apply_auto_crossfade: false,
        place_on_selected_track: false,
        rename_copies: None,
    });
    assert_eq!(created.len(), 1);

    let entry = tl.params_by_root_track.get(&root).unwrap();
    // 源范围保持不变。
    assert!(
        (entry.tension_edit[0] - 10.0).abs() < 1e-4,
        "source tension intact"
    );
    // 新范围（3s → 帧 600）携带副本曲线。
    assert!(
        (entry.tension_edit[600] - 10.0).abs() < 1e-4,
        "duplicate must carry tension, got {}",
        entry.tension_edit[600]
    );
    assert!(
        (entry.extra_curves.get("volume").expect("volume must exist")[600] - 0.8).abs() < 1e-4,
        "duplicate must carry volume curve"
    );
}

/// ⭐ 核心回归（用户实测场景）：extra 曲线不是工程长度 ——
/// `set_param_frames` 只把它增长到最后一次写入的帧。当剪辑范围超出
/// 曲线数组末尾（剪辑包含该参数的最后一个有效点、其后全是默认值）时，
/// 旧实现的 `get(start..end)` 返回 None → 提取为空 → 移动时旧范围被
/// 清除而新范围什么都没写，曲线被整体销毁（表现为"被初始化"）。
#[test]
fn move_clips_survives_extra_curve_shorter_than_clip_range() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("ShortCurve".into()),
        Some(0.0),
        Some(2.0), // 剪辑 [0s, 2s) = 帧 0..400
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        // tension 是工程长度曲线：整个剪辑范围都有数据。
        for value in entry.tension_edit.iter_mut().take(400) {
            *value = 10.0;
        }
        // volume 模拟 set_param_frames 的增长语义：只写到 0..1s（帧 0..200），
        // 数组长度 = 200。剪辑后半段（200..400）超出数组 = 默认值 1.0，
        // 且 200 就是"最后一个有效参数点"之后的数组末尾。
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.5; 200]);
    }

    // 向右移动 1s：剪辑 [1s, 3s) = 帧 200..600。
    tl.move_clips(
        &[MoveClipPayload {
            clip_id: clip_id.clone(),
            start_sec: 1.0,
            track_id: None,
            ..Default::default()
        }],
        true,
    );

    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();
    // 有效数据搬运到新范围前半段（帧 200..400）。
    let volume = entry
        .extra_curves
        .get("volume")
        .expect("volume curve must exist");
    assert!(
        (volume[200] - 0.5).abs() < 1e-4 && (volume[399] - 0.5).abs() < 1e-4,
        "drawn volume data must survive the move, got {}..{}",
        volume[200],
        volume[399]
    );
    // 剪辑内有效点之后的部分仍是默认值（帧 400..600）。
    assert!(
        (volume[500] - 1.0).abs() < 1e-4,
        "frames past the last valid point must stay default, got {}",
        volume[500]
    );
    // 旧范围恢复默认。
    assert!(
        (volume[0] - 1.0).abs() < 1e-4 && (volume[100] - 1.0).abs() < 1e-4,
        "vacated range must be restored to default"
    );
    // tension 照常搬运。
    assert!(
        (entry.tension_edit[200] - 10.0).abs() < 1e-4,
        "tension must follow the clip"
    );
}

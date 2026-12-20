use super::*;
use crate::sync::MutexExt;

#[test]
fn clip_take_switch_cycle_and_remove_keep_projection_in_sync() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("TakeTest".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/audio/a.wav".into()),
        )
        .clone();

    let second = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        let mut take = clip.active_take().clone();
        take.id = new_id("take");
        take.name = "Take B".to_string();
        take.source_start_sec = 3.0;
        take.source_end_sec = 7.0;
        take
    };
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.add_take(second.clone());
    }

    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        let original_active = clip.active_take_id.clone().unwrap();
        clip.switch_active_take(&second.id).unwrap();
        assert_eq!(clip.source_start_sec, 3.0);
        assert_eq!(clip.source_end_sec, 7.0);
        clip.cycle_active_take(1);
        assert_eq!(
            clip.active_take_id.as_deref(),
            Some(original_active.as_str())
        );
        assert_eq!(clip.source_start_sec, 0.0);
        assert!(clip.remove_take(&second.id).is_ok());
        assert_eq!(clip.takes.len(), 1);
        let last_id = clip.takes[0].id.clone();
        assert!(
            clip.remove_take(&last_id).is_err(),
            "last take cannot be removed"
        );
    }
}

#[test]
fn split_clip_splits_every_take_independent_of_sync_setting() {
    let _sync_guard = SYNC_EDITS_TEST_LOCK.lock_or_recover();
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    let take_ids = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        let first_id = clip.takes[0].id.clone();
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.name = "Take B".to_string();
        second.source_path = Some("C:/b.wav".to_string());
        second.duration_sec = Some(30.0);
        second.duration_frames = None;
        second.source_sample_rate = None;
        second.source_start_sec = 20.0;
        second.source_end_sec = 30.0;
        // 本测试考察非 Loop 分割：克隆自默认 Loop 的 active take 会带上
        // loop=true，必须显式关闭。
        second.loop_enabled = false;
        clip.add_take(second);
        // 本测试考察非 Loop 分割的窗口数学：add_clip 按进程级默认开启
        // Loop，须显式关闭并 sync 回全部 Take 后再分割。
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        vec![first_id, clip.takes[1].id.clone()]
    };

    // 显式关闭进程级同步设置：分割仍然必须作用于全部 Take。
    crate::config::set_sync_edits_across_takes(false);
    let right_id = tl.split_clip(&clip_id, 2.0).unwrap();

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert_eq!(left.takes.len(), 2);
    assert_eq!(right.takes.len(), 2);

    assert!((left.takes[0].source_start_sec - 0.0).abs() < 1e-9);
    assert!((left.takes[0].source_end_sec - 2.0).abs() < 1e-9);
    assert!((right.takes[0].source_start_sec - 2.0).abs() < 1e-9);
    assert!((right.takes[0].source_end_sec - 4.0).abs() < 1e-9);

    assert!(
        (left.takes[1].source_start_sec - 20.0).abs() < 1e-9,
        "left.take1 ss = {}",
        left.takes[1].source_start_sec
    );
    assert!(
        (left.takes[1].source_end_sec - 22.0).abs() < 1e-9,
        "left.take1 se = {} (loop={})",
        left.takes[1].source_end_sec,
        left.takes[1].loop_enabled
    );
    assert!(
        (right.takes[1].source_start_sec - 22.0).abs() < 1e-9,
        "right.take1 ss = {}",
        right.takes[1].source_start_sec
    );
    assert!(
        (right.takes[1].source_end_sec - 24.0).abs() < 1e-9,
        "right.take1 se = {}",
        right.takes[1].source_end_sec
    );

    assert_eq!(
        take_ids.len(),
        2,
        "original ids captured for mapping sanity"
    );
    crate::config::set_sync_edits_across_takes(true);
}

#[test]
fn pack_and_explode_clips_into_takes_roundtrip_geometry() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let a = tl
        .add_clip(
            Some(track_id.clone()),
            Some("A".into()),
            Some(1.0),
            Some(2.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    let b = tl
        .add_clip(
            Some(track_id),
            Some("B".into()),
            Some(0.0),
            Some(2.5),
            Some("C:/b.wav".into()),
        )
        .clone();
    // Clip 级拉伸速率应并入聚合后的 Take 自身速率，新 Clip 级速率为 1。
    // 平铺 playback_rate 是组合有效速率（权威）：倍率与有效速率须一致地
    // 设为 2，sync 后 Take 自身速率保持 1，pack 才能把组合速率 2 并入。
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == a).unwrap();
        clip.clip_playback_rate = 2.0;
        clip.playback_rate = 2.0;
        clip.sync_take_from_flat();
    }

    let packed = tl.pack_clips_into_takes(&[a.clone(), b.clone()]).unwrap();
    let clip = tl.clips.iter().find(|c| c.id == packed).unwrap();
    assert_eq!(clip.takes.len(), 2);
    assert!((clip.start_sec - 0.0).abs() < 1e-9);
    // 打包容器覆盖源 Clip 的并集区间：A [1,3] ∪ B [0,2.5] → [0,3]。
    assert!((clip.length_sec - 3.0).abs() < 1e-9);
    assert!((clip.clip_playback_rate - 1.0).abs() < f32::EPSILON);
    assert!(
        (clip.takes[0].playback_rate - 2.0).abs() < f32::EPSILON,
        "A 的 Clip×Take 速率应并入第一个 Take，实际 = {}",
        clip.takes[0].playback_rate
    );
    assert_eq!(
        tl.clips.iter().filter(|c| c.id == a || c.id == b).count(),
        0
    );

    let exploded = tl.explode_clip_takes(&packed);
    assert_eq!(exploded.len(), 2);
    assert_eq!(tl.clips.len(), 2);
}

/// "将 Take 展开为独立音频块"向下展开回归：第 idx 个 Take 放到源轨道
/// 可视顺序下方第 idx 行；下方没有现成轨道时克隆源轨道设置新建。
#[test]
fn explode_clip_takes_places_takes_downward_across_tracks() {
    let mut tl = TimelineState::default();
    let track_a = tl.tracks[0].id.clone();
    let track_b = tl.add_track(Some("B".into()), None, None);
    let track_c = tl.add_track(Some("C".into()), None, None);

    let clip_id = tl.add_clip(
        Some(track_a.clone()),
        Some("Multi".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        for n in 1..4 {
            let mut take = clip.active_take().clone();
            take.id = new_id("take");
            take.name = format!("Take {n}");
            clip.add_take(take);
        }
    }
    assert_eq!(tl.tracks.len(), 3);

    let exploded = tl.explode_clip_takes(&clip_id);
    assert_eq!(exploded.len(), 4);

    let track_of = |cid: &String| {
        tl.clips
            .iter()
            .find(|c| c.id == *cid)
            .map(|c| c.track_id.clone())
            .unwrap()
    };
    assert_eq!(track_of(&exploded[0]), track_a, "take 1 stays on track A");
    assert_eq!(track_of(&exploded[1]), track_b, "take 2 lands on track B");
    assert_eq!(track_of(&exploded[2]), track_c, "take 3 lands on track C");

    // 第 4 个 Take：下方没有现成轨道 → 新建轨道 D（克隆 A 的设置）。
    let track_d = track_of(&exploded[3]);
    assert_ne!(track_d, track_a, "take 4 must get a new track");
    assert_eq!(tl.tracks.len(), 4, "one track auto-created for take 4");
    let track_a_meta = tl.tracks.iter().find(|t| t.id == track_a).unwrap();
    let track_d_meta = tl.tracks.iter().find(|t| t.id == track_d).unwrap();
    assert_eq!(track_d_meta.parent_id, track_a_meta.parent_id);
    assert_eq!(
        track_d_meta.pitch_analysis_algo,
        track_a_meta.pitch_analysis_algo
    );
    assert_eq!(track_d_meta.name, track_a_meta.name);
    assert_eq!(track_d_meta.volume, track_a_meta.volume);

    // 可视顺序自上而下为 A、B、C、D。
    assert_eq!(
        tl.visual_track_ids(),
        vec![track_a, track_b, track_c, track_d]
    );
}

#[test]
fn clip_take_remap_preserves_active_pointer() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(Some(track_id), Some("R".into()), Some(0.0), Some(2.0), None)
        .clone();
    let old_ids = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        let mut take = clip.active_take().clone();
        take.id = new_id("take");
        let second_id = take.id.clone();
        clip.add_take(take);
        clip.switch_active_take(&second_id).unwrap();
        let ids: Vec<String> = clip.takes.iter().map(|t| t.id.clone()).collect();
        ids
    };
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.remap_take_ids();
        let new_ids: Vec<String> = clip.takes.iter().map(|t| t.id.clone()).collect();
        assert_ne!(old_ids, new_ids);
        assert_eq!(
            clip.active_take_id.as_deref(),
            Some(new_ids[1].as_str()),
            "active 指向重映射后的第二个 take"
        );
    }
}

// ── 方向翻转（倒放）的源窗口/锚点换算 ──────────────────────────────

/// 核心回归：非 Loop 正放 Clip 的存储 se 可能是陈旧值（派生窗口模型下
/// 不参与消费数学）。右键“倒放”翻转方向时必须以原消费窗口 [ss, ss+len·r)
/// 推导新锚点 se —— 否则裁剪过的 Clip 倒放后会播到陈旧 se 所指的文件末段。
#[test]
fn reverse_flip_preserves_consumed_window_with_stale_source_end() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("R".into()),
            Some(0.0),
            Some(8.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        // 模拟陈旧存储：长度 8、组合速率 1 的有效消费终点是 18，
        // 存储 se 停留在导入期的文件末端值。
        clip.source_end_sec = 30.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(
        (clip.source_end_sec - 18.0).abs() < 1e-9,
        "se 应换算为原消费窗口终点 18，实际 {}",
        clip.source_end_sec
    );
    assert!((clip.source_start_sec - 10.0).abs() < 1e-9);
    let (win_start, win_end) = clip_playback_window_sec(clip);
    assert!((win_start - 10.0).abs() < 1e-9);
    assert!((win_end - 18.0).abs() < 1e-9);
    let take = clip.active_take();
    assert!(take.reversed);
    assert!((take.source_end_sec - 18.0).abs() < 1e-9);
}

/// 倒放 → 正放的对称方向：以倒放消费窗口 [se−len·r, se) 的起点换算
/// 新锚点 ss，存储中的陈旧 ss（不参与倒放消费数学）必须被覆盖。
#[test]
fn unreverse_flip_preserves_consumed_window_with_stale_source_start() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("R".into()),
            Some(0.0),
            Some(8.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.reversed = true;
        clip.source_end_sec = 18.0;
        // 陈旧 ss：倒放消费窗口 [10, 18) 不读该字段。
        clip.source_start_sec = 999.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(false),
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(!clip.reversed);
    assert!(
        (clip.source_start_sec - 10.0).abs() < 1e-9,
        "ss 应换算为原倒放窗口起点 10，实际 {}",
        clip.source_start_sec
    );
    let (win_start, win_end) = clip_playback_window_sec(clip);
    assert!((win_start - 10.0).abs() < 1e-9);
    assert!((win_end - 18.0).abs() < 1e-9);
}

/// “同步编辑所有 Take”下的方向翻转：每个 Take 按自身组合消费速率
/// （clip 倍率 × take 速率）换算窗口，不能共享 flat 的同一窗口。
#[test]
fn reverse_flip_sync_converts_every_take_with_own_rate() {
    let _sync_guard = SYNC_EDITS_TEST_LOCK.lock_or_recover();
    crate::config::set_sync_edits_across_takes(true);
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 14.0;
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.playback_rate = 2.0;
        second.source_start_sec = 5.0;
        second.source_end_sec = 20.0;
        clip.add_take(second);
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    let take1 = &clip.takes[0];
    assert!(take1.reversed);
    assert!(
        (take1.source_end_sec - 14.0).abs() < 1e-9,
        "take1 se = {}",
        take1.source_end_sec
    );
    let take2 = &clip.takes[1];
    assert!(take2.reversed);
    assert!(
        (take2.source_end_sec - 13.0).abs() < 1e-9,
        "take2（rate 2）se 应为 5 + 4×2 = 13，实际 {}",
        take2.source_end_sec
    );
    crate::config::set_sync_edits_across_takes(true);
}

/// 关闭同步设置时，Clip 级倒放只翻转 active take；inactive take 的
/// 方向与窗口保持不变。
#[test]
fn reverse_flip_without_sync_touches_active_take_only() {
    let _sync_guard = SYNC_EDITS_TEST_LOCK.lock_or_recover();
    crate::config::set_sync_edits_across_takes(false);
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 14.0;
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.source_start_sec = 20.0;
        second.source_end_sec = 24.0;
        clip.add_take(second);
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(clip.takes[0].reversed);
    assert!((clip.takes[0].source_end_sec - 14.0).abs() < 1e-9);
    assert!(!clip.takes[1].reversed, "inactive take 不被翻转");
    assert!((clip.takes[1].source_start_sec - 20.0).abs() < 1e-9);
    assert!((clip.takes[1].source_end_sec - 24.0).abs() < 1e-9);
    crate::config::set_sync_edits_across_takes(true);
}

/// 单 Take 倒放命令：翻转目标 Take 的窗口按其自身速率换算；inactive
/// take 不动 flat 投影，active take 物化到 flat。
#[test]
fn set_clip_take_reversed_flips_only_target_take() {
    let _sync_guard = SYNC_EDITS_TEST_LOCK.lock_or_recover();
    crate::config::set_sync_edits_across_takes(false);
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("Multi".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    let take2_id = {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 14.0;
        clip.sync_take_from_flat();
        let mut second = clip.active_take().clone();
        second.id = new_id("take");
        second.playback_rate = 2.0;
        second.source_start_sec = 5.0;
        second.source_end_sec = 20.0;
        let id = second.id.clone();
        clip.add_take(second);
        id
    };
    // 翻转 inactive take：返回 false，flat 与其它 take 不变。
    let flipped_active = tl
        .set_clip_take_reversed(&clip_id, &take2_id, true)
        .unwrap();
    assert!(!flipped_active);
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(!clip.reversed, "inactive take 翻转不改 flat 投影");
        assert!(!clip.takes[0].reversed);
        let take2 = &clip.takes[1];
        assert!(take2.reversed);
        assert!(
            (take2.source_end_sec - 13.0).abs() < 1e-9,
            "take2 se 应为 5 + 4×1×2 = 13，实际 {}",
            take2.source_end_sec
        );
    }
    // 翻转 active take：返回 true，flat 投影随 take 物化。
    let take1_id = {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        clip.takes[0].id.clone()
    };
    let flipped_active = tl
        .set_clip_take_reversed(&clip_id, &take1_id, true)
        .unwrap();
    assert!(flipped_active);
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(clip.reversed);
        assert!((clip.source_end_sec - 14.0).abs() < 1e-9);
        assert!((clip.source_start_sec - 10.0).abs() < 1e-9);
        assert!(clip.active_take().reversed);
    }
    // 幂等：目标方向与当前一致时不改动窗口。
    let flipped_active = tl
        .set_clip_take_reversed(&clip_id, &take1_id, true)
        .unwrap();
    assert!(flipped_active);
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!((clip.source_end_sec - 14.0).abs() < 1e-9);
    }
    crate::config::set_sync_edits_across_takes(true);
}

/// Loop take 的方向翻转以**原方向消费区间**为准换算锚点：正放锚 12、
/// D=30、span=4 → 翻为倒放后锚定消费终点 mod(12+4, 30) = 16（自 16 降奏
/// 覆盖 [12,16) 的镜像），而非正放起点 12；翻回正放还原 mod(16−4, 30)=12。
#[test]
fn reverse_flip_loop_anchors_at_consumption_end() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(4.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.duration_sec = Some(30.0);
        clip.sync_take_from_flat();
        clip.source_start_sec = 12.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(clip.reversed);
        assert!(
            (clip.source_end_sec - 16.0).abs() < 1e-9,
            "Loop 倒放锚应为消费终点 mod(12+4, 30) = 16，实际 {}",
            clip.source_end_sec
        );
        assert!((clip.source_start_sec - 12.0).abs() < 1e-9);
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(false),
            ..Default::default()
        },
    );
    {
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        assert!(!clip.reversed);
        assert!(
            (clip.source_start_sec - 12.0).abs() < 1e-9,
            "Loop 正放锚应还原为消费起点 mod(16−4, 30) = 12，实际 {}",
            clip.source_start_sec
        );
    }
}

/// 用户场景回归：10s 媒体、Loop 开启（应用默认）、Clip 修剪为源 [2,4)
/// （存储 se 停留在导入期的 10），倒放必须锚定消费终点 4 —— 自 4 降奏
/// 覆盖 4~2s，而不是从正放锚 2 向下降奏到 [0,2)。
#[test]
fn reverse_flip_loop_trimmed_region_plays_backwards_in_place() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(2.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.duration_sec = Some(10.0);
        clip.sync_take_from_flat();
        clip.source_start_sec = 2.0;
        // 陈旧存储：导入期的文件末端值。
        clip.source_end_sec = 10.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(
        (clip.source_end_sec - 4.0).abs() < 1e-9,
        "Loop 倒放锚应为 mod(2+2, 10) = 4，实际 {}",
        clip.source_end_sec
    );
    assert!((clip.source_start_sec - 2.0).abs() < 1e-9);
}

/// 变速下的 Loop 翻转：span 按组合速率换算 —— 源窗口锚 2、组合速率 2
/// （clip 长 2s 消费 4 源秒）→ 倒放锚 mod(2 + 2×2, 10) = 6。
#[test]
fn reverse_flip_loop_with_rate_uses_combined_span() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("L".into()),
            Some(0.0),
            Some(2.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.duration_sec = Some(10.0);
        clip.sync_take_from_flat();
        clip.source_start_sec = 2.0;
        clip.playback_rate = 2.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!(
        (clip.source_end_sec - 6.0).abs() < 1e-9,
        "Loop 倒放锚应为 mod(2+2×2, 10) = 6，实际 {}",
        clip.source_end_sec
    );
}

/// 显式携带源窗口的 reversed 请求（粘贴/导入模板路径）以调用方窗口为准，
/// 不做方向换算。
#[test]
fn reverse_patch_with_explicit_window_skips_conversion() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl
        .add_clip(
            Some(track_id),
            Some("R".into()),
            Some(0.0),
            Some(8.0),
            Some("C:/a.wav".into()),
        )
        .clone();
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.sync_take_from_flat();
        clip.source_start_sec = 10.0;
        clip.source_end_sec = 30.0;
        clip.sync_take_from_flat();
    }
    tl.patch_clip_state(
        &clip_id,
        ClipStatePatch {
            reversed: Some(true),
            source_start_sec: Some(2.0),
            source_end_sec: Some(6.0),
            ..Default::default()
        },
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    assert!(clip.reversed);
    assert!((clip.source_start_sec - 2.0).abs() < 1e-9);
    assert!((clip.source_end_sec - 6.0).abs() < 1e-9);
}

use super::*;
use crate::midi_import::MidiNoteEvent;
use crate::models::PitchRange;

#[test]
fn pitch_reference_content_duration_uses_note_extent() {
    // 纯音高参考块（无源媒体）的内容时长 = 音符内容最大结束时间，
    // 使其 Loop 周期与普通媒体 Clip 完全一致（回绕整个内容，
    // 而非窗口跨度 [source_start, source_end]）。
    let json = serde_json::json!({
        "id": "pref-1",
        "track_id": "track_main",
        "name": "ref",
        "start_sec": 0.0,
        "length_sec": 4.5,
        "source_start_sec": 1.0,
        "source_end_sec": 2.0,
        "playback_rate": 1.0,
        "gain": 1.0,
        "muted": false,
        "fade_in_sec": 0.0,
        "fade_out_sec": 0.0,
        "fade_in_curve": "sine",
        "fade_out_curve": "sine",
        "midi_note_data": [
            {"startSec": 1.0, "endSec": 2.0, "note": 60.0, "velocity": 100, "channel": 0},
            {"startSec": 2.0, "endSec": 4.25, "note": 62.0, "velocity": 100, "channel": 0}
        ]
    });
    let mut clip: Clip = serde_json::from_value(json).expect("clip should deserialize");
    assert!(clip.source_path.is_none());
    assert_eq!(
        clip_source_media_duration_sec(&clip),
        Some(4.25),
        "content duration must come from note extent"
    );
    assert_ne!(
        clip_loop_cycle_span_sec(&clip),
        Some(1.0),
        "must NOT use the window span as cycle"
    );
    clip.loop_enabled = true;
    assert_eq!(clip_loop_cycle_span_sec(&clip), Some(4.25));
}

// ── 音高参考块（Pitch Reference）的分割：不变式 PN ──────────────

/// 造一个纯音高参考块（无源媒体），音符铺满 `[0, length_sec]`。
/// 返回 `(timeline, clip_id, 原始音符)`。
fn make_pitch_reference_clip(length_sec: f64) -> (TimelineState, String, Vec<MidiNoteEvent>) {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let id = tl.add_clip(
        Some(tid),
        Some("ref".into()),
        Some(0.0),
        Some(length_sec),
        None,
    );
    // 四个逐秒音符：60 / 61 / 62 / 63 —— 分割后能一眼看出左右两段各显示哪一半。
    let notes: Vec<MidiNoteEvent> = (0..4)
        .map(|i| MidiNoteEvent {
            start_sec: i as f64,
            end_sec: i as f64 + 1.0,
            note: 60.0 + i as f32,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        })
        .collect();
    let clip = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
    clip.midi_note_data = Some(notes.clone());
    clip.midi_fill_gaps = true;
    clip.color = "cyan".into();
    clip.pitch_range = Some(PitchRange {
        min: 0.0,
        max: 127.0,
    });
    // 不变式 PN 的基准形态：窗口 == 音符内容域。
    clip.source_start_sec = 0.0;
    clip.source_end_sec = length_sec;
    clip.playback_rate = 1.0;
    clip.reversed = false;
    clip.loop_enabled = false;
    clip.sync_take_from_flat();
    (tl, id, notes)
}

/// 分割音高参考块后，**两段都保留完整音符**，只有窗口按常规 Clip 的规则派生。
///
/// 回归背景：旧实现在 `split_clip_take_window` 里把右段音符平移 `-left_len`
/// 并裁剪/丢弃越界音符，与同一函数按**源域**派生的窗口坐标系不一致 ——
/// 右段的音符整体落在自己的窗口之外，音高线直接消失；Loop 下还会让内容
/// 时长 D 漂移，永久改变回绕周期。
#[test]
fn split_pitch_reference_keeps_full_notes_in_both_halves() {
    let (mut tl, clip_id, original) = make_pitch_reference_clip(4.0);
    let right_id = tl
        .split_clip(&clip_id, 2.0)
        .expect("splitting inside the clip must succeed");

    let left = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .expect("left half");
    let right = tl
        .clips
        .iter()
        .find(|c| c.id == right_id)
        .expect("right half");

    // 音符一个字节都没动（这是"完全不影响音高线数据"的字面含义）。
    assert_eq!(left.midi_note_data.as_deref(), Some(original.as_slice()));
    assert_eq!(right.midi_note_data.as_deref(), Some(original.as_slice()));

    // 窗口/几何按常规 Clip 的规则派生。
    assert!((left.length_sec - 2.0).abs() < 1e-9);
    assert!((left.source_start_sec - 0.0).abs() < 1e-9);
    assert!((left.source_end_sec - 2.0).abs() < 1e-9);
    assert!((right.start_sec - 2.0).abs() < 1e-9);
    assert!((right.length_sec - 2.0).abs() < 1e-9);
    assert!((right.source_start_sec - 2.0).abs() < 1e-9);
    assert!((right.source_end_sec - 4.0).abs() < 1e-9);
}

/// 右段显示的必须是音高线的**后半段**（而不是空白、也不是整条线）。
///
/// 用生产路径 `build_fallback_pitch_from_midi`（引擎 / assemble / export
/// 共用的音符 → 可见曲线映射）来判定，避免在测试里复刻一份渲染数学。
#[test]
fn split_pitch_reference_right_half_shows_second_half_of_curve() {
    let (mut tl, clip_id, _) = make_pitch_reference_clip(4.0);
    let right_id = tl.split_clip(&clip_id, 2.0).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    let fp = 5.0;
    let (src_start, src_end, loop_cycle) = midi_remap_context(right);
    let curve = TimelineState::build_fallback_pitch_from_midi(
        right.length_sec,
        fp,
        right.midi_note_data.as_deref().unwrap_or(&[]),
        right.playback_rate,
        right.reversed,
        src_start,
        src_end,
        loop_cycle,
    );

    // 右段窗口 [2,4] → 只应出现 62 / 63；左半段的 60 / 61 一律不得出现。
    assert!(
        curve.iter().all(|&v| v == 0.0 || v >= 62.0),
        "left-half pitches leaked into the right half: {:?}",
        curve
    );
    assert_eq!(curve.first().copied(), Some(62.0));
    assert_eq!(curve.get(200).copied(), Some(63.0));
    // 4s 的音高线在右段里应当铺满 2s，而不是只剩零头。
    assert!(curve.iter().filter(|&&v| v > 0.0).count() >= 380);
}

/// Loop 下分割不得改变内容时长 D（= 音符最大结束时间），否则回绕周期漂移。
#[test]
fn split_pitch_reference_loop_keeps_content_duration() {
    let (mut tl, clip_id, _) = make_pitch_reference_clip(4.0);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = true;
        clip.sync_take_from_flat();
    }
    let right_id = tl.split_clip(&clip_id, 2.0).unwrap();

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // 两段的内容时长仍是完整音符跨度 —— 裁剪音符会让它掉到 2.0。
    assert_eq!(clip_source_media_duration_sec(left), Some(4.0));
    assert_eq!(clip_source_media_duration_sec(right), Some(4.0));
    // Loop 左段保留原锚点；右段锚点按左段消费量对 D 回绕。
    assert!((left.source_start_sec - 0.0).abs() < 1e-9);
    assert!((right.source_start_sec - 2.0).abs() < 1e-9);
}

// ── can_split_at ─────────────────────────────────────────────
/// **不变量：`can_split_at` 与 `split_clip` 的判据逐点一致。**
///
/// 命令层靠 `can_split_at` 决定「要不要打撤销点」（空操作分割不得在历史里
/// 留下一步），前端靠它决定「在此处分割」是否可点。三者只要有一处漂移，
/// 就会重现用户报的两种症状之一：按了没反应，或撤销栈里塞满空步。
///
/// 这里用**同一批采样点**分别跑两个函数，断言二者同真同假 —— 比各自写死
/// 期望值更能防住将来的常数改动（比如把 1e-6 改成 1e-3）。
#[test]
fn can_split_at_matches_split_clip_edge_convention() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let clip = tl.add_clip(Some(tid), Some("A".into()), Some(1.0), Some(2.0), None);
    // 片段覆盖 [1.0, 3.0]。
    let samples = [
        -1.0,
        0.0,
        0.999,
        1.0,
        1.0 + 1e-9,
        1.0 + 1e-7,
        1.0 + 1e-5,
        1.5,
        3.0 - 1e-5,
        3.0 - 1e-7,
        3.0 - 1e-9,
        3.0,
        3.5,
        10.0,
        f64::NAN,
        f64::INFINITY,
    ];
    for t in samples {
        let mut probe = tl.clone();
        let cut = probe.split_clip(&clip, t).is_some();
        assert_eq!(
            tl.can_split_at(&clip, t),
            cut,
            "can_split_at 与 split_clip 在 t={t} 处不一致"
        );
    }
    // 不存在的 clip 一律不可分割（命令层据此直接返回，不打点）。
    assert!(!tl.can_split_at("no-such-clip", 1.5));
}

/// 空操作分割必须**零副作用**：不能新建 clip、不能改几何、不能动工程长度。
#[test]
fn split_at_edge_is_noop() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let clip = tl.add_clip(Some(tid), Some("A".into()), Some(1.0), Some(2.0), None);
    let before_clips = tl.clips.len();
    let before_project_sec = tl.project_sec;
    for t in [1.0, 3.0, 0.5, 99.0] {
        assert!(!tl.can_split_at(&clip, t), "t={t} 不该可分割");
        assert!(tl.split_clip(&clip, t).is_none(), "t={t} 不该产生右段");
    }
    assert_eq!(tl.clips.len(), before_clips);
    assert_eq!(tl.project_sec, before_project_sec);
}

// ── split_clips_at tests ──────────────────────────────────────
/// Split a grouped clip: left half keeps original group_id, right half gets new group_id.
#[test]
fn split_clips_at_basic() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
    );
    let c2 = tl.add_clip(Some(tid), Some("B".into()), Some(3.0), Some(2.0), None);
    tl.group_clips(&[c1.clone(), c2.clone()]);

    let orig_group = tl
        .clips
        .iter()
        .find(|c| c.id == c1)
        .unwrap()
        .group_id
        .clone();
    assert!(orig_group.is_some());

    tl.split_clips_at(std::slice::from_ref(&c1), 1.0);

    // Left half (start_sec ≈ 0.0) keeps original group
    let left = tl
        .clips
        .iter()
        .find(|c| c.start_sec < 0.5 && c.id != c2)
        .unwrap();
    assert_eq!(left.group_id, orig_group);

    // Right half (start_sec ≈ 1.0) gets new group
    let right = tl
        .clips
        .iter()
        .find(|c| c.start_sec >= 0.5 && c.id != c2)
        .unwrap();
    assert!(right.group_id.is_some());
    assert_ne!(right.group_id, orig_group);
}

/// Right-side group with only 1 member gets dissolved after split.
#[test]
fn split_clips_at_dissolves_small_groups() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    // c1 at 0.0..2.0, c2 at 0.5..0.8 (entirely left of split point at 1.0)
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        None,
    );
    let c2 = tl.add_clip(Some(tid), Some("B".into()), Some(0.5), Some(0.3), None);
    tl.group_clips(&[c1.clone(), c2.clone()]);

    // Split c1 at 1.0. c2 starts at 0.5 < 1.0 so stays in original (left) group.
    // Left group: left half of c1 + c2 = 2 members → survives.
    // Right group: right half of c1 only → 1 member → dissolved.
    tl.split_clips_at(std::slice::from_ref(&c1), 1.0);

    // Right half of c1 should have no group (dissolved)
    let right_half = tl
        .clips
        .iter()
        .find(|c| c.start_sec >= 0.9 && c.id != c2)
        .unwrap();
    assert!(
        right_half.group_id.is_none(),
        "right half should have no group"
    );

    // Left half and c2 should still be in the original group
    let left_half = tl
        .clips
        .iter()
        .find(|c| c.start_sec < 0.5 && c.id != c2)
        .unwrap();
    assert!(left_half.group_id.is_some(), "left half should keep group");
    assert!(
        tl.clips
            .iter()
            .find(|c| c.id == c2)
            .unwrap()
            .group_id
            .is_some(),
        "c2 should keep group"
    );
}

/// Unsplit clip entirely to the right of the split point moves to the new group.
#[test]
fn split_clips_at_unsplit_member_to_right() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("left".into()),
        Some(0.0),
        Some(2.0),
        None,
    );
    let c2 = tl.add_clip(Some(tid), Some("right".into()), Some(2.5), Some(1.0), None);
    tl.group_clips(&[c1.clone(), c2.clone()]);

    let orig_group = tl
        .clips
        .iter()
        .find(|c| c.id == c1)
        .unwrap()
        .group_id
        .clone();

    // Split c1 at 1.0; c2 is at 2.5 > 1.0 so it goes to the right group
    tl.split_clips_at(std::slice::from_ref(&c1), 1.0);

    // c2 should have moved to the new right group
    let c2_after = tl.clips.iter().find(|c| c.id == c2).unwrap();
    assert!(c2_after.group_id.is_some());
    assert_ne!(c2_after.group_id, orig_group);
}

/// Unsplit clip to the left of the split point keeps the original group.
#[test]
fn split_clips_at_unsplit_member_stays_left() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);
    let c1 = tl.add_clip(
        Some(tid.clone()),
        Some("early".into()),
        Some(0.0),
        Some(1.0),
        None,
    );
    let c2 = tl.add_clip(Some(tid), Some("later".into()), Some(3.0), Some(2.0), None);
    tl.group_clips(&[c1.clone(), c2.clone()]);

    let orig_group = tl
        .clips
        .iter()
        .find(|c| c.id == c1)
        .unwrap()
        .group_id
        .clone();

    // Split c2 at 4.0; c1 is at 0.0 < 4.0 so it stays in original group
    tl.split_clips_at(std::slice::from_ref(&c2), 4.0);

    let c1_after = tl.clips.iter().find(|c| c.id == c1).unwrap();
    assert_eq!(c1_after.group_id, orig_group);
}

/// Splitting clips from different groups simultaneously assigns distinct right-side groups.
#[test]
fn split_clips_at_mixed_groups() {
    let mut tl = TimelineState::default();
    let tid = tl.add_track(Some("T1".into()), None, None);

    // Group A
    let a1 = tl.add_clip(
        Some(tid.clone()),
        Some("A1".into()),
        Some(0.0),
        Some(2.0),
        None,
    );
    let a2 = tl.add_clip(
        Some(tid.clone()),
        Some("A2".into()),
        Some(3.0),
        Some(1.0),
        None,
    );
    tl.group_clips(&[a1.clone(), a2.clone()]);
    let group_a = tl
        .clips
        .iter()
        .find(|c| c.id == a1)
        .unwrap()
        .group_id
        .clone();

    // Group B
    let b1 = tl.add_clip(Some(tid), Some("B1".into()), Some(5.0), Some(2.0), None);
    let b2 = tl.add_clip(None, Some("B2".into()), Some(8.0), Some(1.0), None);
    tl.group_clips(&[b1.clone(), b2.clone()]);
    let group_b = tl
        .clips
        .iter()
        .find(|c| c.id == b1)
        .unwrap()
        .group_id
        .clone();

    assert_ne!(group_a, group_b);

    // Split one clip from each group（切割点必须落在对应 clip 范围内，
    // 否则 split 是无操作、不会产生右组 —— 见 split_clips_at 的 clamp 规则）
    tl.split_clips_at(std::slice::from_ref(&a1), 1.0);
    tl.split_clips_at(std::slice::from_ref(&b1), 6.0);

    // Each group should have at least 2 distinct group_ids after split (original + new)
    let mut groups: std::collections::HashSet<String> = std::collections::HashSet::new();
    for clip in &tl.clips {
        if let Some(ref gid) = clip.group_id {
            groups.insert(gid.clone());
        }
    }
    // Original group_a, new right group for A, original group_b, new right group for B
    assert!(
        groups.len() >= 4,
        "expected >=4 groups, got {}",
        groups.len()
    );
}

#[test]
fn split_clip_with_transition_fade_only_sets_boundary_fades() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 本用例验证**非 Loop** 的分割窗口推进语义（新建 Clip 默认 Loop 开启）。
        clip.loop_enabled = false;
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
        clip.playback_rate = 2.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: Some("lateSlight".to_string()),
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.5).abs() < 1e-9);
    assert!((left.fade_out_sec - 0.1).abs() < 1e-9);
    assert!((left.source_end_sec - 2.0).abs() < 1e-9);
    assert!((right.start_sec - 0.5).abs() < 1e-9);
    assert!((right.length_sec - 1.5).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.1).abs() < 1e-9);
    assert!((right.source_start_sec - 2.0).abs() < 1e-9);
    // 新版预设（lateSlight = 形状 2）：淡出侧默认曲率 -1、淡入侧 +1。
    assert_eq!(left.fade_out_shape, 2.0);
    assert_eq!(left.fade_out_dir, -1.0);
    assert_eq!(right.fade_in_shape, 2.0);
    assert_eq!(right.fade_in_dir, 1.0);
}

#[test]
fn split_transition_keep_preserves_original_fade_curves() {
    // "keep"（curve=None）= 分割后保留原 Clip 的淡化曲线类型，不再修改：
    // 只写淡化时长，不碰 shape/dir。
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.fade_out_shape = 3.5; // 小数变体（基础族 3）
        clip.fade_out_dir = 0.6;
        clip.fade_in_shape = 5.1;
        clip.fade_in_dir = -0.4;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None, // "keep" → 调用层映射为 None
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    // 时长照常写入……
    assert!((left.fade_out_sec - 0.1).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.1).abs() < 1e-9);
    // ……但曲线类型（形状/曲率）原样保留，包括小数变体。
    assert_eq!(left.fade_out_shape, 3.5);
    assert_eq!(left.fade_out_dir, 0.6);
    assert_eq!(right.fade_in_shape, 5.1);
    assert_eq!(right.fade_in_dir, -0.4);
}

/// 活跃 Take 为 MIDI 时，分割过渡（淡化 / 延伸重叠）必须被忽略：
/// 分割照常发生，但不得在 MIDI 块上写 fade / auto fade / 延长几何。
#[test]
fn split_transition_is_ignored_for_midi_active_take() {
    let note = MidiNoteEvent {
        start_sec: 0.0,
        end_sec: 1.0,
        note: 60.0,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    };
    let make_clip = |tl: &mut TimelineState| -> String {
        let track_id = tl.add_track(Some("MIDI".to_string()), None, None);
        let clip_id = tl
            .add_clip(
                Some(track_id),
                Some("MIDI".into()),
                Some(0.0),
                Some(2.0),
                None,
            )
            .clone();
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.loop_enabled = false;
        clip.set_midi_take(crate::midi_take::MidiTakeData::new_midi_take(
            vec![note],
            2.0,
            "MIDI".into(),
        ));
        clip_id
    };

    // ① 淡化模式：不写 fade。
    let mut tl = TimelineState::default();
    let clip_id = make_clip(&mut tl);
    let fade_options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.2,
        duration_percent: 1.0,
        curve: Some("linear".to_string()),
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 1.0, &fade_options)
        .expect("split should create right clip");
    {
        let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
        assert!((left.length_sec - 1.0).abs() < 1e-9);
        assert!((right.length_sec - 1.0).abs() < 1e-9);
        assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
        assert!((right.fade_in_sec - 0.0).abs() < 1e-9);
    }

    // ② 延伸重叠模式：分割几何保持原样，不产生重叠/auto fade。
    let mut tl2 = TimelineState::default();
    let clip_id2 = make_clip(&mut tl2);
    let overlap_options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.5,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: true,
    };
    let right_id2 = tl2
        .split_clip_with_transition(&clip_id2, 1.0, &overlap_options)
        .expect("split should create right clip");
    {
        let left = tl2.clips.iter().find(|c| c.id == clip_id2).unwrap();
        let right = tl2.clips.iter().find(|c| c.id == right_id2).unwrap();
        assert!((left.length_sec - 1.0).abs() < 1e-9);
        assert!((right.start_sec - 1.0).abs() < 1e-9);
        assert!((right.length_sec - 1.0).abs() < 1e-9);
        assert!((left.auto_fade_out_sec - 0.0).abs() < 1e-9);
        assert!((right.auto_fade_in_sec - 0.0).abs() < 1e-9);
    }
}

#[test]
fn split_clip_with_transition_extend_overlap_preserves_source_position() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 非 Loop 语义用例（新建 Clip 默认 Loop 开启）。
        clip.loop_enabled = false;
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
        clip.playback_rate = 2.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: Some("sSlight".to_string()),
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.6).abs() < 1e-9);
    assert!((left.source_end_sec - 2.2).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.2).abs() < 1e-9);
    assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.start_sec - 0.4).abs() < 1e-9);
    assert!((right.length_sec - 1.6).abs() < 1e-9);
    assert!((right.source_start_sec - 1.8).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.2).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.0).abs() < 1e-9);

    // At the split point, both clips must still reference the same source position.
    let left_source_at_split = left.source_end_sec - (left.length_sec - 0.5) * 2.0;
    let right_source_at_split = right.source_start_sec + (0.5 - right.start_sec) * 2.0;
    assert!((left_source_at_split - 2.0).abs() < 1e-9);
    assert!((right_source_at_split - 2.0).abs() < 1e-9);
}

#[test]
fn split_clip_loop_keeps_window_and_wraps_right_piece() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("Looped".into()),
        Some(0.0),
        Some(6.0),
        None,
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 媒体总长 10s；Clip 锚点从 1s 进入，窗口 [1,3]。
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 3.0;
        clip.duration_sec = Some(10.0);
        clip.playback_rate = 1.0;
        clip.loop_enabled = true;
    }

    let options = SplitTransitionOptions {
        enabled: false,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.0,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 2.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // 左段：保持锚点与窗口不变，仅缩短长度。
    assert!((left.length_sec - 2.5).abs() < 1e-9);
    assert!((left.source_start_sec - 1.0).abs() < 1e-9);
    assert!((left.source_end_sec - 3.0).abs() < 1e-9);
    assert!(left.loop_enabled);

    // 右段：切割点在整个媒体上的环绕位置 = floor_mod(1 + 2.5, 10) = 3.5
    // （Loop 模式下音频只依赖锚点与媒体时长，另一端字段保持原值）。
    assert!((right.start_sec - 2.5).abs() < 1e-9);
    assert!((right.length_sec - 3.5).abs() < 1e-9);
    assert!(right.loop_enabled);
    assert!((right.source_start_sec - 3.5).abs() < 1e-9);
    assert!((right.source_end_sec - 3.0).abs() < 1e-9);
}

#[test]
fn split_transition_extend_overlap_allows_loop_growth_beyond_media() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 媒体只有 2 秒（duration 未设置时 source_file_duration_sec 回退
        // 到 source_end），窗口即整个媒体；Loop 下延伸不再受其限制。
        clip.source_start_sec = 0.0;
        clip.source_end_sec = 2.0;
        clip.duration_sec = Some(2.0);
        clip.loop_enabled = true;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.5,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 1.0, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    // 左段向右延伸 0.5s：源窗口保持不变（循环回绕填充）。
    assert!((left.length_sec - 1.5).abs() < 1e-9);
    assert!((left.source_start_sec - 0.0).abs() < 1e-9);
    assert!((left.source_end_sec - 2.0).abs() < 1e-9);
    // 右段向左延伸 0.5s：锚点沿消费方向**等价回退并环绕**
    // （floor_mod(1.0 − 0.5, 2) = 0.5），保持原有内容的绝对时间线位置
    // —— 与非 Loop 分支"扩展窗口保内容位置"的语义一致；否则重叠区内
    // 左尾与右头会播放错相的内容。另一端字段在 Loop 下不参与渲染。
    assert!((right.start_sec - 0.5).abs() < 1e-9);
    assert!((right.length_sec - 1.5).abs() < 1e-9);
    assert!((right.source_start_sec - 0.5).abs() < 1e-9);
    assert!((right.source_end_sec - 2.0).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_percent_uses_combined_clip_length() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::FadeOnly,
        duration_unit: SplitTransitionDurationUnit::Percent,
        duration_sec: 999.0,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    // 前 0.5s + 后 1.5s = 2.0s，1% = 0.02s
    assert!((left.fade_out_sec - 0.02).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.02).abs() < 1e-9);
    assert!((left.length_sec - 0.5).abs() < 1e-9);
    assert!((right.length_sec - 1.5).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_without_fades_keeps_zero_fades() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: false,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.0).abs() < 1e-9);
    assert!((left.length_sec - 0.6).abs() < 1e-9);
    assert!((right.start_sec - 0.4).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.0).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_handles_reversed_clips() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 非 Loop 语义用例（新建 Clip 默认 Loop 开启）。
        clip.loop_enabled = false;
        clip.source_start_sec = 3.0;
        clip.source_end_sec = 7.0;
        clip.playback_rate = 2.0;
        clip.reversed = true;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: Some("sSlight".to_string()),
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.5, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.6).abs() < 1e-9);
    assert!((left.source_start_sec - 5.8).abs() < 1e-9);
    assert!((right.start_sec - 0.4).abs() < 1e-9);
    assert!((right.length_sec - 1.6).abs() < 1e-9);
    assert!((right.source_end_sec - 6.2).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_clamps_near_timeline_start() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(2.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
        clip.playback_rate = 2.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.005, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 0.105).abs() < 1e-9);
    assert!((right.start_sec - 0.0).abs() < 1e-9);
    assert!((right.length_sec - 2.0).abs() < 1e-9);
    assert!((right.source_start_sec - 1.0).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.105).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.105).abs() < 1e-9);
}

#[test]
fn split_clip_with_transition_overlap_grows_into_silence_beyond_material() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("A".into()), Some(0.0), Some(1.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 非 Loop：向左/向右延伸均无界 —— 左段尾部越过素材末尾(3.0)的
        // 部分渲染为静音；不再按素材可用量钳制。
        clip.loop_enabled = false;
        clip.source_start_sec = 2.0;
        clip.source_end_sec = 3.0;
        clip.duration_sec = Some(3.0);
        clip.playback_rate = 1.0;
    }

    let options = SplitTransitionOptions {
        enabled: true,
        mode: SplitTransitionMode::ExtendOverlap,
        duration_unit: SplitTransitionDurationUnit::Seconds,
        duration_sec: 0.1,
        duration_percent: 1.0,
        curve: None,
        overlap_fades: true,
    };
    let right_id = tl
        .split_clip_with_transition(&clip_id, 0.95, &options)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();
    assert!((left.length_sec - 1.05).abs() < 1e-9);
    assert!((left.source_end_sec - 3.05).abs() < 1e-9);
    assert!((right.start_sec - 0.85).abs() < 1e-9);
    // 右段内容长度 0.05 + 头部延伸 0.1 = 0.15（尾部保持在原 clip 末端 1.0，
    // 延伸只向外侧扩展）。
    assert!((right.length_sec - 0.15).abs() < 1e-9);
    assert!((right.source_start_sec - 2.85).abs() < 1e-9);
    // 重叠 = 左尾增长 + 右头增长 = 0.2；写入时按各自长度钳制
    //（右段长 0.15 < 重叠 0.2）。
    assert!((left.auto_fade_out_sec - 0.2).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.15).abs() < 1e-9);
}

#[test]
fn split_clip_clears_auto_fades_on_cut_edges() {
    let mut tl = TimelineState::default();
    let track_id = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(Some(track_id), Some("B".into()), Some(0.0), Some(3.0), None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // B 与左侧邻居的自动交叉淡化在 fadeIn，与右侧邻居的自动交叉淡化在 fadeOut。
        clip.fade_in_sec = 0.1;
        clip.fade_out_sec = 0.2;
        clip.auto_fade_in_sec = 0.4;
        clip.auto_fade_out_sec = 0.5;
    }

    let right_id = tl
        .split_clip(&clip_id, 1.5)
        .expect("split should create right clip");

    let left = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let right = tl.clips.iter().find(|c| c.id == right_id).unwrap();

    // 切割产生的新边缘（左 clip 右缘、右 clip 左缘）不继承任何淡化（手动/自动）。
    assert!((left.fade_out_sec - 0.0).abs() < 1e-9);
    assert!((left.auto_fade_out_sec - 0.0).abs() < 1e-9);
    assert!((right.fade_in_sec - 0.0).abs() < 1e-9);
    assert!((right.auto_fade_in_sec - 0.0).abs() < 1e-9);

    // 外缘仍然保留对应侧淡化，并按新长度钳制。
    assert!((left.fade_in_sec - 0.1).abs() < 1e-9);
    assert!((left.auto_fade_in_sec - 0.4).abs() < 1e-9);
    assert!((right.fade_out_sec - 0.2).abs() < 1e-9);
    assert!((right.auto_fade_out_sec - 0.5).abs() < 1e-9);
}

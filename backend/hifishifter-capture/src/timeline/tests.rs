use super::*;
use crate::recorder::{ClosedReason, SegmentLoss};

fn segment(origin: i64, values: &[f32]) -> Segment {
    Segment {
        origin,
        sample_rate: 1000,
        planes: vec![values.to_vec(), values.to_vec()],
        filled: values.len(),
        loss: SegmentLoss::First,
        loop_start: None,
        loop_end: None,
        pass_id: 0,
        source_key: None,
        peak: [0.0; 2],
        closed: ClosedReason::Stopped,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

/// 带循环区域的段（模拟 capture 在回卷时写下的 `loop_start` / `loop_end`）。
///
/// 【为什么区域终点要显式给】一圈可能只录了区域的前 40 帧；区域终点仍是宿主
/// 给的 100，而不是段长。用段长推导会让"部分第二圈"变成另一个区域。
fn segment_loop(origin: i64, values: &[f32], loop_start: i64, loop_end: i64) -> Segment {
    Segment {
        loop_start: Some(loop_start),
        loop_end: Some(loop_end),
        ..segment(origin, values)
    }
}

/// 单 take 的便利投影。
fn one(take: u64, segments: &[Segment]) -> (TimelineState, TimelineSummary) {
    build(segments, take, 120.0)
}

/// **不变量：正起点的片段不被裁剪。**
///
/// 【为什么这条必须钉住】裁剪函数的名字里带 "to_project"，很容易被读成"把素材
/// 挪到工程 0"。它真正裁的只有**负**工程时间（pre-roll）。一个 28.000 s 起的
/// 片段必须原样保留 —— 否则"从 28 s 渲染到 61 s"就会变成"从 0 渲染"。
#[test]
fn clamp_keeps_a_positive_start() {
    let segments = [segment(28_000, &[0.5; 100])];
    let (mut timeline, _) = one(1, &segments);
    assert_eq!(timeline.clips.len(), 1);
    let trimmed = clamp_timeline_to_project(&mut timeline);
    assert_eq!(trimmed, 0, "正起点不是 pre-roll");
    assert_eq!(timeline.clips[0].start_sec, 28.0);
}

/// **不变量：映射跟着片段在工程里的位置走，不跟宿主播放头走。**
///
/// 【现场原形】片段在工程 28.000 s（1000 Hz 下 28 000 帧），长 100 帧。映射必须
/// 答 `project(0) == 28 000` —— 不是 0（第四轮的自造起点），也不是宿主留在最后
/// 播放头的那个读数（第三轮的锚点）。
#[test]
fn the_project_map_follows_the_clip_start() {
    let segments = [segment(28_000, &[0.5; 100])];
    let takes = [ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }];
    let map = project_map_from_takes(&takes);
    assert_eq!(map.len(), 1);
    assert_eq!(map[0].tape_start, 0);
    assert_eq!(map[0].tape_end, 100);
    assert_eq!(map[0].project_start, 28_000);
    assert_eq!(map[0].project_end(), 28_100);
}

/// **洞把映射切成两段，第二段不是"磁带帧 = 工程帧"。**
///
/// 【为什么这条必须钉住】"磁带帧号加一个起点"只能表达一片。有洞的素材上，第二片
/// 的磁带偏移与工程起点**不再相等**（这里差 100 帧），任何"起点 + 帧数"的单段
/// 映射都会在洞之后整体错位。
#[test]
fn the_project_map_is_piecewise_across_a_hole() {
    let segments = [segment(0, &[0.5; 100]), segment(200, &[0.5; 100])];
    let takes = [ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }];
    let map = project_map_from_takes(&takes);
    assert_eq!(map.len(), 2);
    assert_eq!(
        (map[0].tape_start, map[0].tape_end, map[0].project_start),
        (0, 100, 0)
    );
    assert_eq!(
        (map[1].tape_start, map[1].tape_end, map[1].project_start),
        (100, 200, 200),
        "洞之后的磁带偏移是 100，而工程起点是 200"
    );
}

/// **桥接出来的洞不能被宣称成"我们录到的素材"。**
///
/// 【为什么这是"起播 0.4~0.7 s 一次咔"的接线端】起播窗口里我们没拿到样本的帧
/// 在段里是数字零、在 `Segment::coverage` 里是**不存在**。`raw_tape` 一直如实发布
/// 这份覆盖，而**处理结果**读的是 `Tape::concat_planes()` —— 覆盖在那里丢了，于是
/// "我们没录到"被当成"我们录到的静音"按满幅输出，洞的两侧各是一次硬切。
///
/// 本用例钉住 `Tape::covered_ranges()` 的形状：它必须与段的覆盖逐帧对应，
/// 且**不含**洞。
#[test]
fn a_bridged_hole_is_not_claimed_as_our_material() {
    let mut with_hole = segment(0, &[0.5; 100]);
    // 前 40 帧与后 40 帧是真拷来的样本，中间 20 帧是桥接出来的零。
    with_hole.coverage[0] = 0..40;
    with_hole.coverage[1] = 60..100;
    with_hole.coverage_len = 2;
    let segments = [with_hole];
    let (tapes, dropped) = build_tapes(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }]);
    assert_eq!(dropped, 0);
    assert_eq!(
        tapes[0].covered_ranges(),
        vec![0..40, 60..100],
        "覆盖必须逐帧对应，洞不得被算进来"
    );
}

/// **"位置由我们按块长接着数"的帧仍然是我们的素材。**
///
/// 【为什么这条契约与 round 23 相反】round 23 曾把 `PositionSource::Synthesized`
/// （现名 `Carried`）期间的帧从覆盖里排除，理由是"位置是我们推的"。实测否掉了它：
/// 宿主在起播窗口里钉住 `projectTimeSamples`、却已经按块长送来时间上相邻的样本，
/// 而我们接着数下去的位置与宿主恢复后给出的读数**一致到块级**（偏移 0.658 s，
/// 一直被 `POSITION_DRIFT_TOLERANCE_SEC` 接受）。把这些帧标成"不是我们的"，
/// 等于把一段真实录音声明成洞：播放侧于是回退宿主原声（前 0.658 s 不受参数线
/// 影响），并在边界处做一次源切换 —— 那正是用户听到的那一下"咔"。
///
/// 【真正的"不属于我们"是什么形状】是"根本没写"：桥接、丢块、回卷裁缝都不登记
/// `coverage`。所以一张表就够了，这条用例钉住的就是"只有一张表"。
#[test]
fn a_carried_position_is_still_our_material() {
    let mut carried = segment(0, &[0.5; 100]);
    carried.coverage[0] = 0..100;
    carried.coverage_len = 1;
    let segments = [carried];
    let (tapes, _) = build_tapes(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }]);
    assert_eq!(
        tapes[0].covered_ranges(),
        vec![0..100],
        "拷到了样本就是我们的素材，位置是怎么来的不参与这个判断"
    );
}

/// 用户真的安静时那一段也是我们的（覆盖不等于"有信号"）。
#[test]
fn a_silent_but_transcribed_block_is_still_claimed() {
    let mut silent = segment(0, &[0.0; 100]);
    silent.coverage[0] = 0..100;
    silent.coverage_len = 1;
    let segments = [silent];
    let (tapes, _) = build_tapes(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }]);
    assert_eq!(tapes[0].covered_ranges(), vec![0..100]);
}
/// 洞**不**给内部边界加 2 ms 边缘淡化：那份工作只属于覆盖边（一份实现）。
#[test]
fn a_hole_does_not_add_an_edge_fade_to_the_inner_boundary() {
    // 第一段 [0,100) 与第二段 [200,300) 在工程上不相邻 ⇒ 投影出两条 clip。
    let segments = [segment(0, &[0.5; 100]), segment(200, &[0.5; 100])];
    let (timeline, _) = one(1, &segments);
    assert_eq!(timeline.clips.len(), 2);
    // 第一条是 take 的头（有淡入），但它**不是** take 的尾（后面还有内容）
    // ⇒ 不得有淡出；第二条反过来。
    assert!(timeline.clips[0].fade_in_sec > 0.0, "take 头要有淡入");
    assert_eq!(timeline.clips[0].fade_out_sec, 0.0, "内部边界不得再淡一次");
    assert_eq!(timeline.clips[1].fade_in_sec, 0.0, "内部边界不得再淡一次");
    assert!(timeline.clips[1].fade_out_sec > 0.0, "take 尾要有淡出");
}
/// 没有覆盖记录的段（旧 sidecar / 测试夹具）按"整段都算录到了"处理。
///
/// 【为什么必须与上一条并存】覆盖是**可选**信息：把它当成"缺省为洞"会让所有
/// 旧工程与全部 ARA 通路变成"我们不拥有任何帧"，整条轨回退宿主原声。
#[test]
fn a_segment_without_a_coverage_record_counts_as_fully_ours() {
    let segments = [segment(0, &[0.5; 100])];
    let (tapes, _) = build_tapes(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }]);
    assert_eq!(tapes[0].covered_ranges(), vec![0..100]);
}

/// **多段拼接时覆盖必须平移到带内偏移并合并。**
///
/// 【为什么要单独钉】源窗是**带内**坐标系：段 k 的带内起点等于前面所有段的帧数
/// 之和。覆盖若留在段内坐标，渲染侧会把第 2 段的洞画到第 1 段里去。
#[test]
fn coverage_follows_the_tape_offset_across_segments() {
    let first = segment(0, &[0.5; 10]);
    let mut second = segment(10, &[0.5; 10]);
    second.coverage[0] = 5..10;
    second.coverage_len = 1;
    let segments = [first, second];
    let (tapes, _) = build_tapes(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }]);
    assert_eq!(
        tapes[0].covered_ranges(),
        vec![0..10, 15..20],
        "第二段的覆盖必须从带内偏移 10 起算"
    );
}

/// **投影 clip 的外部边界必须有微淡化。**
///
/// 【为什么这是问题一的回归】Capture 的 clip 可能从波形中间开始；没有淡化时
/// 播放/停止会听到阶跃。2 ms 不可闻，但足以消除"咔"。
#[test]
fn projected_clips_get_a_micro_fade_at_their_edges() {
    let (timeline, _) = one(1, &[segment(0, &[0.5; 100])]);
    let clip = &timeline.clips[0];
    assert!((clip.fade_in_sec - 0.002).abs() < 1e-9);
    assert!((clip.fade_out_sec - 0.002).abs() < 1e-9);
}

/// 很短的 clip 两侧各淡半长，避免淡入淡出叠在一起。
#[test]
fn a_short_clip_clamps_the_edge_fade_to_half_its_length() {
    let (timeline, _) = one(1, &[segment(0, &[0.5; 2])]);
    let clip = &timeline.clips[0];
    assert!((clip.fade_in_sec - 0.001).abs() < 1e-9);
    assert!((clip.fade_out_sec - 0.001).abs() < 1e-9);
}

/// **不变量：片段名里的秒数是它的时长，不是它在工程上的起点。**
///
/// 【为什么钉住】这个名字是用户在时间轴上唯一能读到的数字。写起点等于把已经画在
/// 那一格的信息重复一遍；而"这一段有多长"没有别的显示位置。1000 Hz 下起点 200 帧
/// 应当是 0.200s、长 50 帧应当是 0.050s —— 名字里必须出现后者。
#[test]
fn a_clip_is_named_after_its_duration() {
    let (timeline, _) = one(1, &[segment(200, &[0.5; 50])]);
    assert_eq!(timeline.clips.len(), 1);
    assert!(
        timeline.clips[0].name.ends_with("@ 0.050s"),
        "名字里的秒数必须是时长，实际 {}",
        timeline.clips[0].name
    );
    assert_eq!(
        timeline.clips[0].active_take().name,
        timeline.clips[0].name,
        "take 与 clip 共用同一个名字，不得分叉"
    );
}

/// 不相交的两段各生成一个片段，且**位置就是工程位置**。
#[test]
fn disjoint_segments_become_clips_at_their_project_positions() {
    let segments = vec![segment(0, &[0.1; 10]), segment(100, &[0.2; 10])];
    let (timeline, summary) = one(7, &segments);
    assert_eq!(summary.clips, 2);
    assert_eq!(timeline.clips.len(), 2);
    // 1000 Hz 下 100 帧 = 0.1 秒。
    assert!((timeline.clips[0].start_sec - 0.0).abs() < 1e-9);
    assert!((timeline.clips[0].length_sec - 0.01).abs() < 1e-9);
    assert!((timeline.clips[1].start_sec - 0.1).abs() < 1e-9);
}

/// **重叠时后来的胜出**，且被覆盖的部分从胜出者的**带内**偏移开始。
#[test]
fn a_later_segment_overwrites_an_earlier_overlap() {
    // 段 1 覆盖 [0,20)，段 2 覆盖 [10,30)。
    let segments = vec![segment(0, &[1.0; 20]), segment(10, &[2.0; 20])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 2, "应切成 [0,10) 与 [10,30) 两片");
    // 第一片：段 1 的 [0,10)。
    assert!((timeline.clips[0].start_sec - 0.0).abs() < 1e-9);
    assert!((timeline.clips[0].length_sec - 0.01).abs() < 1e-9);
    assert!((timeline.clips[0].source_start_sec - 0.0).abs() < 1e-9);
    // 第二片：段 2 的 [10,30)。它的带内起点是 20（段 1 有 20 帧），因此源窗从
    // **带上**的 20 开始 —— 不是从 0。这是"一个 take 一份源"的直接后果：源域是
    // 整条带，而段 2 落在带的后半。
    assert!((timeline.clips[1].start_sec - 0.01).abs() < 1e-9);
    assert!((timeline.clips[1].length_sec - 0.02).abs() < 1e-9);
    assert!((timeline.clips[1].source_start_sec - 0.02).abs() < 1e-9);
    assert!(timeline.clips[1]
        .takes
        .first()
        .is_some_and(|take| take.source_path.as_deref() == Some("capture://1")));
}

/// 后来的段完全盖住早先的段 ⇒ 早先那段整个消失。
#[test]
fn a_later_segment_can_swallow_an_earlier_one_whole() {
    let segments = vec![segment(10, &[1.0; 10]), segment(0, &[2.0; 40])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 1);
    assert!((timeline.clips[0].length_sec - 0.04).abs() < 1e-9);
    assert!(timeline.clips[0]
        .takes
        .first()
        .is_some_and(|take| take.source_path.as_deref() == Some("capture://1")));
}

/// **补录一句只替换它盖住的那一段**（跨 take 的 later-wins）。
///
/// 【为什么这是本模块最重要的契约】第二次录制此前会**整条换掉**时间轴（活动 take
/// 单选）：用户补录一句，之前录的全不见了。这里钉住的是"补录的那一句胜出、其余原样
/// 保留"，并且剩下的片仍然指向**原来那一次**录制的素材。
#[test]
fn a_second_take_replaces_only_the_range_it_covers() {
    let first = vec![segment(0, &[1.0; 100])];
    let second = vec![segment(40, &[2.0; 20])];
    let (timeline, summary) = project(
        &[
            ProjectionTake {
                id: 1,
                segments: &first,
                content_fingerprint: None,
            },
            ProjectionTake {
                id: 2,
                segments: &second,
                content_fingerprint: None,
            },
        ],
        120.0,
    );
    assert_eq!(summary.clips, 3, "头 / 补录 / 尾");
    let spans: Vec<(f64, f64)> = timeline
        .clips
        .iter()
        .map(|clip| (clip.start_sec, clip.length_sec))
        .collect();
    assert!((spans[0].0 - 0.0).abs() < 1e-9 && (spans[0].1 - 0.04).abs() < 1e-9);
    assert!((spans[1].0 - 0.04).abs() < 1e-9 && (spans[1].1 - 0.02).abs() < 1e-9);
    assert!((spans[2].0 - 0.06).abs() < 1e-9 && (spans[2].1 - 0.04).abs() < 1e-9);
    // 补录那一片取第二次录制的素材；两侧仍然是第一次的。
    let sources: Vec<String> = timeline
        .clips
        .iter()
        .map(|clip| clip.active_take().source_path.clone().unwrap_or_default())
        .collect();
    assert_eq!(
        sources,
        vec!["capture://1", "capture://2", "capture://1"],
        "补录只替换它盖住的那一段，两侧仍是第一次录制"
    );
    // 尾片的源偏移必须跟着被切掉的长度走（否则源窗会跨过不存在的素材）。
    let tail = timeline.clips[2].active_take();
    assert!((tail.source_start_sec - 0.06).abs() < 1e-9);
}

/// **一次连续录制横跨多个段 ⇒ 时间轴上是**一个**片段。
///
/// 【为什么这是本轮最重要的回归测试】段是内存容器（8 秒定长），而"一次演奏"是内容。
/// 此前合并要求"同一个段"，于是一次 40 秒录制（5 段）在时间轴上是 5 个片段 ——
/// 用户看到一条被切碎的时间轴，而切分原因对他毫无意义。带（[`Tape`]）让跨段的
/// 偏移连续之后，这条限制才真正消失。
#[test]
fn one_recording_becomes_one_clip_across_many_segments() {
    // 五个首尾相接的段，工程上连续、带内也连续 —— 就是"段满自动切段"的形状。
    let segments = vec![
        segment(0, &[0.1; 8]),
        segment(8, &[0.1; 8]),
        segment(16, &[0.1; 8]),
        segment(24, &[0.1; 8]),
        segment(32, &[0.1; 8]),
    ];
    let (timeline, summary) = one(3, &segments);
    assert_eq!(
        summary.clips, 1,
        "跨段的连续音频必须合成一个片段，而不是一段一个"
    );
    assert_eq!(timeline.clips.len(), 1);
    assert!((timeline.clips[0].start_sec - 0.0).abs() < 1e-9);
    assert!(
        (timeline.clips[0].length_sec - 0.04).abs() < 1e-9,
        "片段必须覆盖全部 40 帧，实际 {}",
        timeline.clips[0].length_sec
    );
    // 源窗必须**逐字**覆盖整条带：这正是"跨段也能是一个连续源窗"的证据。
    let take = timeline.clips[0].active_take();
    assert!((take.source_start_sec - 0.0).abs() < 1e-9);
    assert!((take.source_end_sec - 0.04).abs() < 1e-9);
    // 整条带一份源。
    assert_eq!(take.source_path.as_deref(), Some("capture://3"));
}

/// **静音留在片段里**：起唱前的静音不再把乐句切成两半。
///
/// 【为什么这条必须钉住】静音此前被逐片丢弃，于是"我在这两秒停了手"从时间轴上
/// 消失、后面的内容前移 —— 用户对着自己工程里的位置找不到刚录的东西。
#[test]
fn silence_inside_a_continuous_recording_stays_in_the_clip() {
    // 一段全零（用户还没开口）紧接一段有声：两者工程连续、带内也连续。
    let segments = vec![segment(0, &[0.0; 10]), segment(10, &[0.5; 10])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 1, "静音不该把乐句切成两半");
    assert!((timeline.clips[0].start_sec - 0.0).abs() < 1e-9);
    assert!(
        (timeline.clips[0].length_sec - 0.02).abs() < 1e-9,
        "片段必须从录制起点开始，含前面那段静音"
    );
    assert_eq!(summary.covered_frames, 20);
}

/// **只有右声道有内容时不算静音**。
///
/// 【为什么这条必须钉住】静音判据此前只看第一条平面 —— 于是一个"左声道没接上"
/// 的宿主会让用户录到的内容整片消失，而时间轴上空着、没有任何解释。
#[test]
fn content_on_the_second_channel_is_not_silence() {
    let mut segment = segment(0, &[0.0; 10]);
    segment.planes = vec![vec![0.0; 10], vec![0.4; 10]];
    let (timeline, summary) = one(1, &[segment]);
    assert_eq!(summary.clips, 1, "右声道有内容就必须产生片段");
    assert_eq!(timeline.clips.len(), 1);
}

/// 同一个段里连续的片合并成一个片段（不是一片一个）。
#[test]
fn contiguous_pieces_from_one_segment_merge_into_a_single_clip() {
    let segments = vec![segment(0, &[0.3; 30])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 1);
    assert!((timeline.clips[0].length_sec - 0.03).abs() < 1e-9);
}

/// 含非有限采样的段被丢弃，其余照常 —— 一段坏音频不该让整条时间线消失。
#[test]
fn a_segment_with_nonfinite_samples_is_dropped_without_losing_the_rest() {
    let mut bad = segment(0, &[0.1; 10]);
    bad.planes[0][3] = f32::NAN;
    let segments = vec![bad, segment(20, &[0.2; 10])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.dropped_segments, 1);
    assert_eq!(summary.clips, 1);
    assert!((timeline.clips[0].start_sec - 0.02).abs() < 1e-9);
}

/// 片段 id 稳定：没被覆盖的片在补录之后仍然是同一个 id（否则用户的编辑会错位）。
#[test]
fn clip_ids_are_stable_across_reprojection() {
    let segments = vec![segment(0, &[0.1; 10]), segment(100, &[0.2; 10])];
    let first = one(42, &segments).0;
    let second = one(42, &segments).0;
    let ids = |timeline: &TimelineState| {
        timeline
            .clips
            .iter()
            .map(|clip| clip.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&first), ids(&second));
    // 键是 `(take, 带内偏移)`：段 2 落在带上的第 10 帧。
    assert_eq!(ids(&first), vec!["capture-clip-42-0", "capture-clip-42-10"]);

    // 再录一遍（盖住后半段）：前一片的 id 不变，尾片的偏移变了 ⇒ 换 id。
    let overlay = vec![segment(100, &[0.3; 10])];
    let merged = project(
        &[
            ProjectionTake {
                id: 42,
                segments: &segments,
                content_fingerprint: None,
            },
            ProjectionTake {
                id: 43,
                segments: &overlay,
                content_fingerprint: None,
            },
        ],
        120.0,
    )
    .0;
    assert_eq!(ids(&merged)[0], "capture-clip-42-0", "未被覆盖的片保持 id");
}

/// 投影出的时间线必须能被内核的渲染入口接受（源窗与几何自洽）。
#[test]
fn the_projection_is_renderable() {
    let segments = vec![segment(0, &[0.1; 10]), segment(100, &[0.2; 10])];
    let (timeline, _) = one(1, &segments);
    assert_eq!(timeline.tracks.len(), 1);
    for clip in &timeline.clips {
        assert!(clip.length_sec > 0.0 && clip.length_sec.is_finite());
        assert!(clip.start_sec >= 0.0);
        let take = clip.active_take();
        assert!(take.source_path.is_some(), "每个片段必须有源引用");
        assert!(take.source_end_sec > take.source_start_sec);
        // 1:1 映射：clip 长度 == 源窗长度。
        assert!(
            ((take.source_end_sec - take.source_start_sec) - clip.length_sec).abs() < 1e-9,
            "Capture 是 1:1 映射，源窗长度必须等于片段长度"
        );
    }
    assert!(timeline.project_sec > 0.0);
}

/// **原始磁带必须是捕获样本的逐样本拷贝。**
///
/// 【为什么这是"录出来是噪音"的回归测试】此前原始磁带用 ARA 通路的
/// `mix_plain_regions` 铺片，而那个函数的 `start_in_modification_time` 遵循**宿主**的
/// 单位约定（工程速率秒）。Capture 给的是**源速率秒**，于是"秒"被当成"样本下标"读：
/// 一秒之内反复读同一个样本，铺出来是阶梯状的垃圾 —— 听感上就是噪音。
#[test]
fn the_raw_tape_is_a_verbatim_copy_of_the_captured_samples() {
    let mut segment = segment(4800, &[0.0; 8]);
    segment.planes = vec![
        (0..8).map(|index| index as f32).collect(),
        (0..8).map(|index| -(index as f32)).collect(),
    ];
    let snapshot = raw_tape(&[ProjectionTake {
        id: 1,
        segments: &[segment],
        content_fingerprint: None,
    }])
    .expect("有段就有原始磁带");
    assert_eq!(snapshot.sample_rate, 1000);
    assert_eq!(snapshot.origin_sample, 4800, "起点必须是工程位置，不是 0");
    assert_eq!(
        snapshot.left,
        vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0],
        "原始磁带必须逐样本等于捕获到的内容"
    );
    assert_eq!(
        snapshot.right,
        vec![0.0, -1.0, -2.0, -3.0, -4.0, -5.0, -6.0, -7.0]
    );
}

/// **原始磁带与时间轴必须给出同一份覆盖关系**（否则"听到的"与"看到的"分叉）。
#[test]
fn the_raw_tape_follows_the_same_overlap_rules_as_the_timeline() {
    let first = vec![segment(0, &[1.0; 100])];
    let second = vec![segment(40, &[2.0; 20])];
    let takes = [
        ProjectionTake {
            id: 1,
            segments: &first,
            content_fingerprint: None,
        },
        ProjectionTake {
            id: 2,
            segments: &second,
            content_fingerprint: None,
        },
    ];
    let snapshot = raw_tape(&takes).expect("有段就有原始磁带");
    let (timeline, _) = project(&takes, 120.0);
    assert_eq!(snapshot.left.len(), 100);
    assert_eq!(snapshot.left[..40], [1.0; 40], "补录之前是第一次录制");
    assert_eq!(snapshot.left[40..60], [2.0; 20], "补录覆盖它盖住的那一段");
    assert_eq!(snapshot.left[60..], [1.0; 40], "补录之后回到第一次录制");
    assert_eq!(timeline.clips.len(), 3, "时间轴与它说的是同一件事");
}

/// 没有任何 take（或全是静音）时给出一条**空的**时间线，而不是 `None`。
#[test]
fn an_empty_projection_still_yields_a_timeline() {
    let (timeline, summary) = project(&[], 120.0);
    assert!(timeline.clips.is_empty());
    assert_eq!(timeline.tracks.len(), 1, "界面要有一条空轨可以显示");
    assert_eq!(summary.clips, 0);
    let (silent, summary) = one(1, &[segment(0, &[0.0; 32])]);
    assert!(
        silent.clips.is_empty(),
        "全静音不产生片段（素材为空的判据）"
    );
    assert_eq!(summary.spanned_frames, 32, "跨过的工程帧数仍要如实报出");
    assert_eq!(summary.covered_frames, 0, "没有任何可听内容");
}

/// **Capture 轨道默认开启合成** —— 否则"画完参数线不生效"是默认行为。
///
/// 【为什么这条必须钉住】`compose_enabled` 是"要不要处理这条轨"的总开关。这条轨道
/// 只为被处理而存在（它是插件自己造的编辑轨，宿主那边没有"原声"语义要保留），
/// 所以默认必须是开。默认关着的时候，用户画完线拿到的是一份**静默未处理**的结果。
#[test]
fn the_capture_track_processes_by_default() {
    let (timeline, _) = one(1, &[segment(0, &[0.5; 10])]);
    let track = &timeline.tracks[0];
    assert_eq!(track.id, CAPTURE_TRACK_ID);
    assert!(
        track.compose_enabled,
        "Capture 轨道默认必须开启合成，否则画完参数线不会有任何变化"
    );
}
/// **负 origin 的段在投影时被夹到工程 0，源窗口同步前移。**
///
/// 【为什么必须同时移动源窗口】渲染侧把窗口起点夹到 0 时不会平移源窗口；
/// 只夹 `span.start` 会让 clip 从源的第 0 帧开始播放 —— 整段内容提前一个 pre-roll。
#[test]
fn a_negative_origin_segment_is_clamped_and_keeps_its_source_alignment() {
    let values: Vec<f32> = (0..10).map(|index| index as f32).collect();
    let segments = vec![segment(-5, &values)];
    let (timeline, summary) = one(11, &segments);
    assert_eq!(summary.clips, 1);
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 0.0, "素材域从工程 0 开始");
    assert_eq!(clip.length_sec, 5.0 / 1000.0, "只保留工程 0 之后的 5 帧");
    assert_eq!(
        clip.source_start_sec,
        5.0 / 1000.0,
        "源窗口必须跳过与 pre-roll 等长的帧数"
    );

    // raw_tape 与投影看到同一个域：工程 0 对应源第 5 帧。
    let raw = raw_tape(&[ProjectionTake {
        id: 11,
        segments: &segments,
        content_fingerprint: None,
    }])
    .expect("非空素材必须生成原始带");
    assert_eq!(raw.origin_sample, 0);
    assert_eq!(raw.left[0], 5.0);
    assert_eq!(raw.left.len(), 5);
}

/// **整段都在 0 之前：不产生 clip，也不产生原始带。**
#[test]
fn a_fully_negative_segment_projects_to_nothing() {
    let values = [1.0_f32; 4];
    let segments = vec![segment(-4, &values)];
    let (timeline, summary) = one(12, &segments);
    assert!(timeline.clips.is_empty());
    assert_eq!(summary.clips, 0);
    assert!(raw_tape(&[ProjectionTake {
        id: 12,
        segments: &segments,
        content_fingerprint: None,
    }])
    .is_none());
}

/// **已在内存里的负起点 clip：渲染输入裁剪会同时移动窗口与源偏移。**
#[test]
fn clamp_timeline_to_project_moves_the_window_and_the_source() {
    let mut timeline = TimelineState::default();
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(json!({
        "id": "clip",
        "track_id": "track",
        "name": "clip",
        "start_sec": -0.5,
        "length_sec": 2.0,
        "source_start_sec": 1.0,
        "source_end_sec": 3.0,
        "playback_rate": 1.0,
    }))
    .unwrap();
    clip.fade_in_sec = 0.75;
    clip.snap_offset_sec = 0.25;
    timeline.clips.push(clip);
    assert_eq!(clamp_timeline_to_project(&mut timeline), 1);
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 0.0);
    assert_eq!(clip.length_sec, 1.5);
    assert_eq!(clip.source_start_sec, 1.5);
    assert_eq!(clip.source_end_sec, 3.0);
    assert_eq!(clip.fade_in_sec, 0.25);
    assert_eq!(clip.snap_offset_sec, 0.0);

    // 倒放：被裁掉的是源窗口的**尾端**。
    let mut reversed: hifishifter_kernel::state::Clip = serde_json::from_value(json!({
        "id": "reversed",
        "track_id": "track",
        "name": "reversed",
        "start_sec": -0.5,
        "length_sec": 2.0,
        "source_start_sec": 1.0,
        "source_end_sec": 3.0,
        "playback_rate": 1.0,
        "reversed": true,
    }))
    .unwrap();
    reversed.normalize_takes();
    let mut timeline = TimelineState::default();
    timeline.clips.push(reversed);
    assert_eq!(clamp_timeline_to_project(&mut timeline), 1);
    assert_eq!(timeline.clips[0].source_end_sec, 2.5);
}

/// **完整一圈 + 部分第二圈 ⇒ 一个合成 Clip。**
///
/// 【为什么这是 FL Studio 报障的回归】旧投影按"最后一圈原子替换整圈"处理，
/// 结果只剩第二圈开头 1.9 s；用户看到两个 Clip，且第一圈尾部被整段删掉。
/// 新语义：后一圈只覆盖它实际录到的帧，没覆盖到的帧保留前一圈 —— 于是
/// 时间线上只有一个 Clip，内容 = 第二圈开头 + 第一圈其余部分。
#[test]
fn a_full_loop_pass_and_a_partial_second_pass_become_one_clip() {
    let segments = vec![
        segment_loop(0, &[1.0; 100], 0, 100),
        segment_loop(0, &[2.0; 40], 0, 100),
    ];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 1);
    assert_eq!(summary.loop_regions, 1);
    assert_eq!(timeline.clips.len(), 1);
    let clip = &timeline.clips[0];
    assert_eq!(clip.id, "capture-loop-clip-0");
    assert!((clip.length_sec - 0.1).abs() < 1e-9);
    assert!((clip.source_start_sec - 0.0).abs() < 1e-9);
    assert!((clip.source_end_sec - 0.1).abs() < 1e-9);
    assert_eq!(
        clip.active_take().source_path.as_deref(),
        Some("capture://loop/0/100")
    );
    // 合成 PCM：前 40 帧来自第二圈，后 60 帧保留第一圈。
    let raw = raw_tape(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }])
    .expect("合成素材必须生成原始带");
    assert_eq!(&raw.left[..40], &[2.0; 40]);
    assert_eq!(&raw.left[40..], &[1.0; 60]);
}

/// **同一循环区域里两段互不重叠的录制仍是两个 Clip。**
#[test]
fn two_disjoint_regions_inside_the_same_loop_stay_two_clips() {
    let segments = vec![
        segment_loop(0, &[1.0; 40], 0, 100),
        segment_loop(60, &[2.0; 40], 0, 100),
    ];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 2, "只相邻不重叠的段不是同一次循环");
    assert_eq!(timeline.clips.len(), 2);
    assert_eq!(summary.loop_regions, 0, "没有重叠就没有合成源");
}

/// **真正的 seek（循环区域之外）保持独立 Clip。**
#[test]
fn a_genuine_seek_outside_the_loop_stays_a_separate_clip() {
    let segments = vec![
        segment_loop(0, &[1.0; 100], 0, 100),
        segment(200, &[2.0; 50]),
    ];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 2);
    assert_eq!(timeline.clips.len(), 2);
    assert!((timeline.clips[1].start_sec - 0.2).abs() < 1e-9);
}

/// **跨 take 的循环圈也合成一个 Clip。**
#[test]
fn cross_take_loop_passes_compose_into_one_clip() {
    let first = vec![segment_loop(0, &[1.0; 100], 0, 100)];
    let second = vec![segment_loop(0, &[2.0; 40], 0, 100)];
    let (timeline, summary) = project(
        &[
            ProjectionTake {
                id: 1,
                segments: &first,
                content_fingerprint: None,
            },
            ProjectionTake {
                id: 2,
                segments: &second,
                content_fingerprint: None,
            },
        ],
        120.0,
    );
    assert_eq!(summary.clips, 1);
    assert_eq!(timeline.clips.len(), 1);
    assert_eq!(
        timeline.clips[0].active_take().source_path.as_deref(),
        Some("capture://loop/0/100")
    );
    let raw = raw_tape(&[
        ProjectionTake {
            id: 1,
            segments: &first,
            content_fingerprint: None,
        },
        ProjectionTake {
            id: 2,
            segments: &second,
            content_fingerprint: None,
        },
    ])
    .expect("合成素材必须生成原始带");
    assert_eq!(&raw.left[..40], &[2.0; 40]);
    assert_eq!(&raw.left[40..], &[1.0; 60]);
}

/// **后一圈的洞保留前一圈内容，且合成 coverage 不宣称洞。**
#[test]
fn a_hole_in_the_later_pass_does_not_erase_the_earlier_pass() {
    let first = segment_loop(0, &[1.0; 100], 0, 100);
    let mut second = segment_loop(0, &[2.0; 100], 0, 100);
    // 第二圈只真的录到 0..40 与 60..100；40..60 是洞（丢块/桥接）。
    second.coverage[0] = 0..40;
    second.coverage[1] = 60..100;
    second.coverage_len = 2;
    let segments = [first, second];
    let raw = raw_tape(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }])
    .expect("合成素材必须生成原始带");
    assert_eq!(&raw.left[..40], &[2.0; 40]);
    assert_eq!(&raw.left[40..60], &[1.0; 20], "洞必须保留前一圈");
    assert_eq!(&raw.left[60..], &[2.0; 40]);
}

/// **预算不足时退回多 Clip，不丢素材。**
#[test]
fn an_unavailable_composition_budget_falls_back_to_per_pass_clips() {
    let segments = vec![
        segment_loop(0, &[1.0; 100], 0, 100),
        segment_loop(0, &[2.0; 40], 0, 100),
    ];
    let takes = [ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }];
    // 预算注入为"永远拿不到额度"：合成必须降级，而不是 panic 或丢段。
    let (tapes, _) = build_tapes_with(&takes, |_| None);
    assert!(tapes.iter().all(|tape| !tape.is_composite()));
    let (timeline, summary) = project_tapes(&tapes, 0, 120.0);
    assert_eq!(summary.clips, 2, "降级后仍保留两圈各自的内容");
    assert_eq!(timeline.clips.len(), 2);
    assert_eq!(summary.loop_regions, 0);
}

/// **两圈完整循环：只留下最后一圈，仍然是一个 clip。**
#[test]
fn two_complete_loop_passes_leave_one_clip() {
    let segments = vec![
        segment_loop(0, &[1.0; 100], 0, 100),
        segment_loop(0, &[2.0; 100], 0, 100),
    ];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 1);
    assert!((timeline.clips[0].length_sec - 0.1).abs() < 1e-9);
    let take = timeline.clips[0].active_take();
    assert!(
        (take.source_start_sec - 0.0).abs() < 1e-9,
        "合成源从区域起点开始，而不是第二圈的带内偏移"
    );
    assert_eq!(
        take.source_path.as_deref(),
        Some("capture://loop/0/100"),
        "两圈完整循环必须是一个合成源"
    );
}

/// **没有循环身份的普通补录保持多 Clip。**
///
/// 【为什么不是"循环"】这两段的 `loop_start` 都是 `None`：投影无法区分
/// "用户回到同一处重录"与"用户只补了开头"，而把任意重叠都合成会吞掉真实的
/// 多段录制。捕获侧在**观测到回卷**时才会写循环身份（见
/// `Capture::note_loop_identity_from_backward_jump`）；有身份的重叠才走合成。
#[test]
fn an_implicit_loop_pass_merges_by_coverage_not_by_metadata() {
    let segments = vec![segment(0, &[1.0; 100]), segment(0, &[2.0; 40])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.covered_frames, 100, "素材范围必须是完整的第一遍");
    assert_eq!(timeline.clips.len(), 2);
    assert!((timeline.clips[0].length_sec - 0.04).abs() < 1e-9);
    assert!((timeline.clips[1].length_sec - 0.06).abs() < 1e-9);
}

/// **跨 take：新 take 只覆盖它走到的那一段，旧 take 的其余部分保留。**
///
/// 【为什么不再"整组替换"】跨 take 的整组替换同样是推断出来的：投影无法知道
/// 用户是"重录整个循环"还是"只补了开头"。按覆盖范围处理是唯一不会丢素材的
/// 解释；要整体丢弃旧 take，应该用 take 管理显式删除。
#[test]
fn a_new_take_replaces_only_the_range_it_covers() {
    // 【为什么用普通段】本条测的是跨 take 的"只覆盖实际范围"；循环身份会让
    // 两段进入合成路径，那是 `cross_take_loop_passes_compose_into_one_clip`
    // 的契约。去掉循环身份，语义才回到本条要钉的补录规则。
    let first = vec![segment(0, &[1.0; 100])];
    let second = vec![segment(0, &[2.0; 40])];
    let (timeline, summary) = project(
        &[
            ProjectionTake {
                id: 1,
                segments: &first,
                content_fingerprint: None,
            },
            ProjectionTake {
                id: 2,
                segments: &second,
                content_fingerprint: None,
            },
        ],
        120.0,
    );
    assert_eq!(summary.covered_frames, 100);
    assert_eq!(timeline.clips.len(), 2);
    assert_eq!(
        timeline.clips[0].active_take().source_path.as_deref(),
        Some("capture://2"),
        "被新 take 覆盖的开头来自新 take"
    );
    assert_eq!(
        timeline.clips[1].active_take().source_path.as_deref(),
        Some("capture://1"),
        "新 take 没走到的尾部必须保留旧 take"
    );
    assert!((timeline.clips[0].length_sec - 0.04).abs() < 1e-9);
    assert!((timeline.clips[1].length_sec - 0.06).abs() < 1e-9);
}
/// **`lead_in` 必须能识别"把一段真实录音声明成洞"。**
///
/// 【为什么这条是本轮的回归】round 23 的 `trusted` 表把 0.658 s 的真实音乐排除出
/// 覆盖，播放侧于是在那一段回退宿主原声（参数线不生效）并在边界咔一下。当时唯一的
/// 发现途径是用户复听；这条断言把同一件事变成一行 ERROR。
#[test]
fn a_falsified_lead_in_is_reported() {
    // 覆盖从第 8 帧起，但第 0 帧就已经有信号 ⇒ 那一段是真实录音，不该被声明成洞。
    let mut covered = segment(0, &[0.5, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9]);
    covered.coverage[0] = 8..10;
    covered.coverage_len = 1;
    let lead = lead_in(&[covered]);
    assert_eq!(lead.synthetic_frames, 8);
    assert!(lead.falsified, "第 0 帧有信号而覆盖从第 8 帧起 ⇒ 这是假洞");
}

/// 真实的前导静音（整段全零）**不是**假洞。
#[test]
fn a_genuine_silent_lead_in_is_not_falsified() {
    let mut covered = segment(0, &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.6]);
    covered.coverage[0] = 8..10;
    covered.coverage_len = 1;
    let lead = lead_in(&[covered]);
    assert_eq!(lead.synthetic_frames, 8);
    assert!(!lead.falsified, "前 8 帧确实是静音：覆盖表是对的，不得误报");
    assert_eq!(lead.first_signal_sec, Some(0.008));
}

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

/// A segment with a loop region (as capture writes `loop_start` / `loop_end` on wrap).
///
/// The region end is explicit: a lap may record only the first 40 frames while the region end
/// stays 100; deriving it from the segment length would turn a partial lap into another region.
fn segment_loop(origin: i64, values: &[f32], loop_start: i64, loop_end: i64) -> Segment {
    Segment {
        loop_start: Some(loop_start),
        loop_end: Some(loop_end),
        ..segment(origin, values)
    }
}

/// Convenience projection of a single take.
fn one(take: u64, segments: &[Segment]) -> (TimelineState, TimelineSummary) {
    build(segments, take, 120.0)
}

/// Invariant: a clip with a positive start is not clamped.
///
/// The clamp function name contains "to_project" and could be read as "move the material to
/// project 0"; it only clamps negative project time (pre-roll). A clip starting at 28.000 s must
/// stay as it is, or "render from 28 s to 61 s" would become "render from 0".
#[test]
fn clamp_keeps_a_positive_start() {
    let segments = [segment(28_000, &[0.5; 100])];
    let (mut timeline, _) = one(1, &segments);
    assert_eq!(timeline.clips.len(), 1);
    let trimmed = clamp_timeline_to_project(&mut timeline);
    assert_eq!(trimmed, 0, "正起点不是 pre-roll");
    assert_eq!(timeline.clips[0].start_sec, 28.0);
}

/// Invariant: the map follows the clip position in the project, not the host playhead.
///
/// Clip at project 28.000 s (28 000 frames at 1000 Hz), 100 frames long: the map must answer
/// `project(0) == 28 000`, not 0 (round-4 invented start) and not the last host playhead reading
/// (round-3 anchor).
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

/// A hole splits the map in two, and the second part is not "tape frame = project frame".
///
/// "Tape frame plus one start" can express only one piece. With a hole, the tape offset of the
/// second piece no longer equals its project start (100 frames apart here), so any single
/// "start + frames" map would be off after the hole.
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

/// A bridged hole must not be claimed as recorded material.
///
/// This is the wire end of the "click at 0.4~0.7 s after start" fix: frames we never received
/// are zeros in the segment and absent from `Segment::coverage`, but the processed result reads
/// `Tape::concat_planes()` where the coverage is lost. This pins the shape of
/// `Tape::covered_ranges()`: it must match the segment coverage frame by frame and exclude holes.
#[test]
fn a_bridged_hole_is_not_claimed_as_our_material() {
    let mut with_hole = segment(0, &[0.5; 100]);
    // The first 40 and last 40 frames are really copied; the middle 20 are bridged zeros.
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

/// Frames whose position we carried forward by block length are still our material.
///
/// This contract is the opposite of round 23, which excluded frames during
/// `PositionSource::Synthesized` (now `Carried`) from coverage. Measurements rejected that: the
/// host pins `projectTimeSamples` in the start window but already sends time-adjacent samples,
/// and our carried position agrees with the position the host reports after resuming to block
/// level (offset 0.658 s, accepted by `POSITION_DRIFT_TOLERANCE_SEC`). Marking them "not ours"
/// declares a real recording a hole, so playback falls back to the host audio for the first
/// 0.658 s and switches source at the boundary: the audible click. "Not ours" really means "never
/// written" (bridging, dropped blocks and loop-wrap stitching register no `coverage`), so one
/// table suffices; this pins "only one table".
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

/// A stretch where the user was really quiet is also ours (coverage does not mean "has signal").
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
/// A hole does not add the 2 ms edge fade at the internal boundary: that belongs to the
/// coverage edge only (one implementation).
#[test]
fn a_hole_does_not_add_an_edge_fade_to_the_inner_boundary() {
    // Segments [0,100) and [200,300) are not adjacent in the project => two clips.
    let segments = [segment(0, &[0.5; 100]), segment(200, &[0.5; 100])];
    let (timeline, _) = one(1, &segments);
    assert_eq!(timeline.clips.len(), 2);
    // The first clip is the take head (fade-in) but not the take tail => no fade-out; the
    // second is the reverse.
    assert!(timeline.clips[0].fade_in_sec > 0.0, "take 头要有淡入");
    assert_eq!(timeline.clips[0].fade_out_sec, 0.0, "内部边界不得再淡一次");
    assert_eq!(timeline.clips[1].fade_in_sec, 0.0, "内部边界不得再淡一次");
    assert!(timeline.clips[1].fade_out_sec > 0.0, "take 尾要有淡出");
}
/// Segments without coverage records (old sidecars, fixtures) count as fully recorded.
///
/// Coverage is optional information; "default to hole" would make old projects and all ARA paths
/// own no frames, and the whole track would fall back to the host audio.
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

/// With several segments, coverage must be shifted to in-tape offsets and merged.
///
/// The source window is in tape coordinates (segment k starts at the sum of earlier frame
/// counts); coverage left in segment coordinates would draw segment 2's hole inside segment 1.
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

/// The outer edges of a projected clip must have a micro fade (a clip can start mid-waveform;
/// without it playback start/stop clicks; 2 ms is inaudible but removes the click).
#[test]
fn projected_clips_get_a_micro_fade_at_their_edges() {
    let (timeline, _) = one(1, &[segment(0, &[0.5; 100])]);
    let clip = &timeline.clips[0];
    assert!((clip.fade_in_sec - 0.002).abs() < 1e-9);
    assert!((clip.fade_out_sec - 0.002).abs() < 1e-9);
}

/// A very short clip fades half its length on each side so the fades do not overlap.
#[test]
fn a_short_clip_clamps_the_edge_fade_to_half_its_length() {
    let (timeline, _) = one(1, &[segment(0, &[0.5; 2])]);
    let clip = &timeline.clips[0];
    assert!((clip.fade_in_sec - 0.001).abs() < 1e-9);
    assert!((clip.fade_out_sec - 0.001).abs() < 1e-9);
}

/// Invariant: the seconds in a clip name are its duration, not its project start.
///
/// The name is the only number the user can read on the timeline; the start is already drawn.
/// At 1000 Hz a start of 200 frames is 0.200s and a length of 50 frames is 0.050s; the name must
/// contain the latter.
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

/// Two disjoint segments each produce a clip, and the position is the project position.
#[test]
fn disjoint_segments_become_clips_at_their_project_positions() {
    let segments = vec![segment(0, &[0.1; 10]), segment(100, &[0.2; 10])];
    let (timeline, summary) = one(7, &segments);
    assert_eq!(summary.clips, 2);
    assert_eq!(timeline.clips.len(), 2);
    // 100 frames at 1000 Hz = 0.1 s.
    assert!((timeline.clips[0].start_sec - 0.0).abs() < 1e-9);
    assert!((timeline.clips[0].length_sec - 0.01).abs() < 1e-9);
    assert!((timeline.clips[1].start_sec - 0.1).abs() < 1e-9);
}

/// On overlap the later one wins, and the surviving part starts at the winner's in-tape offset.
#[test]
fn a_later_segment_overwrites_an_earlier_overlap() {
    // Segment 1 covers [0,20), segment 2 covers [10,30).
    let segments = vec![segment(0, &[1.0; 20]), segment(10, &[2.0; 20])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 2, "应切成 [0,10) 与 [10,30) 两片");
    // First piece: [0,10) of segment 1.
    assert!((timeline.clips[0].start_sec - 0.0).abs() < 1e-9);
    assert!((timeline.clips[0].length_sec - 0.01).abs() < 1e-9);
    assert!((timeline.clips[0].source_start_sec() - 0.0).abs() < 1e-9);
    // Second piece: [10,30) of segment 2. Its in-tape start is 20 (segment 1 has 20 frames), so
    // the source window starts at tape 20, not 0 (one source per take).
    assert!((timeline.clips[1].start_sec - 0.01).abs() < 1e-9);
    assert!((timeline.clips[1].length_sec - 0.02).abs() < 1e-9);
    assert!((timeline.clips[1].source_start_sec() - 0.02).abs() < 1e-9);
    assert!(timeline.clips[1]
        .takes
        .first()
        .is_some_and(|take| take.source_path.as_deref() == Some("capture://1")));
}

/// A later segment fully covering an earlier one makes the earlier one disappear.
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

/// Re-recording a phrase replaces only the part it covers (cross-take later-wins).
///
/// This is the most important contract of the module: a second recording used to replace the
/// whole timeline (single active take). The re-recorded phrase wins, the rest stays, and the
/// remaining pieces still point at the original recording's material.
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
    // The re-recorded piece uses the second recording; both sides are still the first.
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
    // The tail's source offset must follow the cut length (else the window crosses material
    // that does not exist).
    let tail = timeline.clips[2].active_take();
    assert!((tail.source_start_sec - 0.06).abs() < 1e-9);
}

/// One continuous recording spanning several segments is one clip on the timeline.
///
/// Segments are 8 s memory containers while a performance is content; merging used to require
/// "the same segment", so a 40 s recording (5 segments) became 5 clips. [`Tape`] makes offsets
/// continuous across segments and removes that limit.
#[test]
fn one_recording_becomes_one_clip_across_many_segments() {
    // Five segments end to end, continuous in project and tape: the "segment full, cut" shape.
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
    // The source window must cover the whole tape exactly: one contiguous window across segments.
    let take = timeline.clips[0].active_take();
    assert!((take.source_start_sec - 0.0).abs() < 1e-9);
    assert!((take.source_end_sec - 0.04).abs() < 1e-9);
    // One source for the whole tape.
    assert_eq!(take.source_path.as_deref(), Some("capture://3"));
}

/// Silence stays in the clip: silence before the first note no longer splits the phrase.
///
/// Silence used to be dropped piece by piece, so "I stopped for two seconds" vanished and later
/// content moved forward.
#[test]
fn silence_inside_a_continuous_recording_stays_in_the_clip() {
    // An all-zero segment (user not yet singing) followed by a sounding one; both continuous.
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

/// Content only in the right channel is not silence.
///
/// The silence test used to look only at the first plane, so a host with "left channel not
/// connected" made the recording vanish with no explanation.
#[test]
fn content_on_the_second_channel_is_not_silence() {
    let mut segment = segment(0, &[0.0; 10]);
    segment.planes = vec![vec![0.0; 10], vec![0.4; 10]];
    let (timeline, summary) = one(1, &[segment]);
    assert_eq!(summary.clips, 1, "右声道有内容就必须产生片段");
    assert_eq!(timeline.clips.len(), 1);
}

/// Contiguous pieces inside one segment merge into one clip (not one clip per piece).
#[test]
fn contiguous_pieces_from_one_segment_merge_into_a_single_clip() {
    let segments = vec![segment(0, &[0.3; 30])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.clips, 1);
    assert!((timeline.clips[0].length_sec - 0.03).abs() < 1e-9);
}

/// A segment with non-finite samples is dropped, the rest is fine: one bad segment must not
/// erase the timeline.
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

/// Clip ids are stable: an uncovered piece keeps its id after re-recording (else edits shift).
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
    // The key is `(take, in-tape offset)`: segment 2 starts at tape frame 10.
    assert_eq!(ids(&first), vec!["capture-clip-42-0", "capture-clip-42-10"]);

    // Record again (covering the second half): the first piece keeps its id, the tail's offset
    // changed => new id.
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

/// The projected timeline must be accepted by the kernel render entry (consistent geometry).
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
        // 1:1 mapping: clip length == source window length.
        assert!(
            ((take.source_end_sec - take.source_start_sec) - clip.length_sec).abs() < 1e-9,
            "Capture 是 1:1 映射，源窗长度必须等于片段长度"
        );
    }
    assert!(timeline.project_sec > 0.0);
}

/// The raw tape must be a sample-for-sample copy of the captured samples.
///
/// Regression for "the recording is noise": the raw tape used the ARA `mix_plain_regions`,
/// whose `start_in_modification_time` is in host units (project-rate seconds) while Capture
/// gives source-rate seconds, so "seconds" were read as sample indices (a staircase of garbage).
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

/// The raw tape and the timeline must give the same overlap result (else heard and seen diverge).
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

/// With no take (or only silence) the result is an empty timeline, not `None`.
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

/// The Capture track has compose enabled by default, else "drawn lines have no effect" would be
/// the default. `compose_enabled` is the master switch and this track exists only to be
/// processed, so it must default to on.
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
/// A segment with a negative origin is clamped to project 0 and the source window shifts with it
/// (clamping only `span.start` would play from source frame 0, one pre-roll early).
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
        clip.source_start_sec(),
        5.0 / 1000.0,
        "源窗口必须跳过与 pre-roll 等长的帧数"
    );

    // `raw_tape` and the projection see the same domain: project 0 is source frame 5.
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

/// A segment entirely before 0 produces neither a clip nor a raw tape.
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

/// A negative-start clip already in memory: the render-input clamp moves window and source
/// offset together.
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
    assert_eq!(clip.source_start_sec(), 1.5);
    assert_eq!(clip.source_end_sec(), 3.0);
    assert_eq!(clip.fade_in_sec, 0.25);
    assert_eq!(clip.snap_offset_sec, 0.0);

    // Reversed: the clipped part is the tail of the source window.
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
    assert_eq!(timeline.clips[0].source_end_sec(), 2.5);
}

/// A full lap plus a partial second lap compose into one clip.
///
/// Regression for an FL Studio report: the old projection replaced the whole lap atomically
/// and kept only the first 1.9 s of lap two (two clips, lap one's tail deleted). Now the later
/// lap overwrites only the frames it recorded: one clip = start of lap two + rest of lap one.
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
    assert!((clip.source_start_sec() - 0.0).abs() < 1e-9);
    assert!((clip.source_end_sec() - 0.1).abs() < 1e-9);
    assert_eq!(
        clip.active_take().source_path.as_deref(),
        Some("capture://loop/0/100")
    );
    // Composed PCM: first 40 frames from lap two, last 60 kept from lap one.
    let raw = raw_tape(&[ProjectionTake {
        id: 1,
        segments: &segments,
        content_fingerprint: None,
    }])
    .expect("合成素材必须生成原始带");
    assert_eq!(&raw.left[..40], &[2.0; 40]);
    assert_eq!(&raw.left[40..], &[1.0; 60]);
}

/// Two non-overlapping recordings in the same loop region stay two clips.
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

/// A real seek (outside the loop region) stays a separate clip.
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

/// Loop laps across takes also compose into one clip.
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

/// A hole in the later lap keeps the earlier lap's content, and the composed coverage does not
/// claim the hole.
#[test]
fn a_hole_in_the_later_pass_does_not_erase_the_earlier_pass() {
    let first = segment_loop(0, &[1.0; 100], 0, 100);
    let mut second = segment_loop(0, &[2.0; 100], 0, 100);
    // Lap two really recorded only 0..40 and 60..100; 40..60 is a hole (dropped/bridged).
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

/// When the budget is insufficient fall back to several clips; no material is lost.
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
    // Budget injected as "never granted": composition must degrade, not panic or drop segments.
    let (tapes, _) = build_tapes_with(&takes, |_| None);
    assert!(tapes.iter().all(|tape| !tape.is_composite()));
    let (timeline, summary) = project_tapes(&tapes, 0, 120.0);
    assert_eq!(summary.clips, 2, "降级后仍保留两圈各自的内容");
    assert_eq!(timeline.clips.len(), 2);
    assert_eq!(summary.loop_regions, 0);
}

/// Two full laps: only the last lap remains, still one clip.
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

/// Plain re-recording without a loop identity stays several clips.
///
/// Both segments have `loop_start == None`; the projection cannot tell "re-record the same
/// place" from "added the start", and composing arbitrary overlaps would swallow real
/// multi-segment recordings. Capture writes a loop identity only on an observed wrap (see
/// `Capture::note_loop_identity_from_backward_jump`); only identified overlaps compose.
#[test]
fn an_implicit_loop_pass_merges_by_coverage_not_by_metadata() {
    let segments = vec![segment(0, &[1.0; 100]), segment(0, &[2.0; 40])];
    let (timeline, summary) = one(1, &segments);
    assert_eq!(summary.covered_frames, 100, "素材范围必须是完整的第一遍");
    assert_eq!(timeline.clips.len(), 2);
    assert!((timeline.clips[0].length_sec - 0.04).abs() < 1e-9);
    assert!((timeline.clips[1].length_sec - 0.06).abs() < 1e-9);
}

/// Across takes: the new take covers only the part it reached; the rest of the old take stays.
///
/// Whole-group replacement across takes would also be inferred; the projection cannot know
/// "re-record the whole loop" from "added the start". Overlap-based handling is the only reading
/// that never loses material; discarding an old take is an explicit delete in take management.
#[test]
fn a_new_take_replaces_only_the_range_it_covers() {
    // Plain segments: a loop identity would route both into composition, which is the contract
    // of `cross_take_loop_passes_compose_into_one_clip`.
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
/// `lead_in` must detect "a real recording declared a hole".
///
/// Round 23's `trusted` table excluded 0.658 s of real music from coverage, so playback fell
/// back to host audio there and clicked at the boundary; this turns that into one ERROR line.
#[test]
fn a_falsified_lead_in_is_reported() {
    // Coverage starts at frame 8 but signal exists at frame 0 => real recording, not a hole.
    let mut covered = segment(0, &[0.5, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9]);
    covered.coverage[0] = 8..10;
    covered.coverage_len = 1;
    let lead = lead_in(&[covered]);
    assert_eq!(lead.synthetic_frames, 8);
    assert!(lead.falsified, "第 0 帧有信号而覆盖从第 8 帧起 ⇒ 这是假洞");
}

/// Real leading silence (all zeros) is not a false hole.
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

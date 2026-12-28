use super::*;

fn cell(segments: &[ProjectMapSegment]) -> ProjectMapCell {
    let cell = ProjectMapCell::default();
    cell.publish(7, segments);
    cell
}

fn segment(tape_start: i64, tape_end: i64, project_start: i64, take: u64) -> ProjectMapSegment {
    ProjectMapSegment {
        tape_start,
        tape_end,
        project_start,
        take,
    }
}

/// Invariant: host reading outside the clip and no content candidate => `Auto` has no anchor.
///
/// Field case: clip start 28.000 s (1 344 000 frames), host `projectTimeSamples` left at 893 720 by
/// VEGAS. Falling back to the clip start was a guess that shifted renders starting outside the
/// clip.
#[test]
fn a_playhead_outside_every_clip_gets_no_anchor_unless_clip_is_forced() {
    const RATE: i64 = 48_000;
    let cell = cell(&[segment(0, 1_581_056, 28 * RATE, 1)]);
    assert!(
        cell.anchor(893_720, AnchorPolicy::Auto).is_none(),
        "窗口外 + 没有内容索引候选 ⇒ 没有锚点"
    );
    assert!(cell.anchor(0, AnchorPolicy::Auto).is_none());
    // Forced for comparison: the clip start.
    let clip = cell
        .anchor(893_720, AnchorPolicy::Clip)
        .expect("Clip 仍给片段起点");
    assert_eq!(clip.source, AnchorSource::Clip);
    assert_eq!(clip.project(0), Some(28 * RATE));
    assert_eq!(clip.project(RATE), Some(29 * RATE));
}

/// Invariant: with the host reading at a playhead inside the clip, only the `Playhead` policy
/// follows it.
///
/// Field case, VEGAS preview: clip at 15.000 s, playhead at 33.625 s (1 614 000), pre-roll feeds 9
/// 040 frames from the playhead. In Render As the same reading is the last cursor.
#[test]
fn a_preview_that_starts_mid_item_needs_forced_policy_for_a_playhead_anchor() {
    const RATE: i64 = 48_000;
    const CLIP_START: i64 = 15 * RATE;
    const PLAYHEAD: i64 = 1_614_000; // 33.625 s
    let cell = cell(&[segment(0, 1_568_768, CLIP_START, 1)]);
    assert!(
        cell.anchor(PLAYHEAD, AnchorPolicy::Auto).is_none(),
        "钉住域的 Auto 不拿 hint 当锚"
    );
    let anchor = cell
        .anchor(PLAYHEAD, AnchorPolicy::Playhead)
        .expect("显式 Playhead 必须有锚点");
    assert_eq!(anchor.source, AnchorSource::Playhead);
    assert_eq!(anchor.project(0), Some(PLAYHEAD));
    assert_eq!(anchor.project(9_040), Some(PLAYHEAD + 9_040));
    assert_eq!(
        anchor.project(1_568_768),
        None,
        "越过片段末尾的帧没有映射，必须退回直通"
    );
}

/// Invariant: when playback starts at the clip start, both criteria give the same number.
/// All round-5 field cases had this shape, so they could not reveal the defect; this pins why.
#[test]
fn a_preview_at_the_item_start_is_unchanged() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let cell = cell(&[segment(0, 960_000, START, 1)]);
    assert!(
        cell.anchor(START, AnchorPolicy::Auto).is_none(),
        "Auto 在钉住域没有位置证据"
    );
    let playhead = cell.anchor(START, AnchorPolicy::Playhead).unwrap();
    let clip = cell.anchor(START, AnchorPolicy::Clip).unwrap();
    assert_eq!(playhead.source, AnchorSource::Playhead);
    assert_eq!(clip.source, AnchorSource::Clip);
    for tape in [0_i64, 1, RATE, 960_000 - 1] {
        assert_eq!(
            playhead.project(tape),
            clip.project(tape),
            "从片段起点起播时两个锚点必须同值（tape={tape}）"
        );
    }
}

/// No mapping answers `None` (the caller falls back to pass-through).
#[test]
fn an_empty_table_answers_none() {
    let cell = ProjectMapCell::default();
    assert!(cell.anchor(0, AnchorPolicy::Auto).is_none());
    assert!(cell.is_empty());
}

/// Outside every segment answers `None`.
#[test]
fn a_tape_frame_outside_every_segment_answers_none() {
    let cell = cell(&[segment(0, 960, 5_000, 1)]);
    let anchor = cell
        .anchor(5_000, AnchorPolicy::Playhead)
        .expect("显式 Playhead 必须有锚点");
    assert!(anchor.project(960).is_none(), "片段末尾之外没有映射");
    assert!(anchor.project(-1).is_none(), "负的喂入帧没有意义");
    // Reading outside the window: `Auto` has no anchor.
    assert!(cell.anchor(-1, AnchorPolicy::Auto).is_none());
    // The forced clip start still works.
    let before = cell
        .anchor(-1, AnchorPolicy::Clip)
        .expect("Clip 仍给片段起点");
    assert_eq!(before.source, AnchorSource::Clip);
    assert!(before.project(-1).is_none());
}

/// Multiple takes: the segment containing the host reading wins; outside all of them, the
/// earliest segment in the project is used.
#[test]
fn the_hint_disambiguates_two_takes() {
    // Both takes' tape frames start at 0 (one source each); project positions differ.
    let cell = cell(&[segment(0, 1_000, 10_000, 1), segment(0, 1_000, 40_000, 2)]);
    assert!(
        cell.anchor(40_500, AnchorPolicy::Auto).is_none(),
        "Auto 钉住域不拿 hint 当锚"
    );
    let second = cell.anchor(40_500, AnchorPolicy::Playhead).unwrap();
    assert_eq!(second.take, 2, "读数在第二片里，必须选第二片");
    assert_eq!(second.source, AnchorSource::Playhead);
    assert_eq!(second.project(0), Some(40_500));

    let first = cell.anchor(10_500, AnchorPolicy::Playhead).unwrap();
    assert_eq!(first.take, 1);
    assert_eq!(first.project(0), Some(10_500));

    // Reading outside both segments: `Auto` does not guess.
    assert!(cell.anchor(0, AnchorPolicy::Auto).is_none());
    // The forced clip start takes the earliest segment.
    let fallback = cell.anchor(0, AnchorPolicy::Clip).unwrap();
    assert_eq!(fallback.take, 1);
    assert_eq!(fallback.source, AnchorSource::Clip);
    assert_eq!(fallback.project(0), Some(10_000));
}

/// After republishing, old readings are invalid at once (revision and content change together).
#[test]
fn republishing_replaces_the_table() {
    let cell = cell(&[segment(0, 1_000, 10_000, 1)]);
    assert_eq!(cell.revision(), 7);
    cell.publish(9, &[segment(0, 2_000, 20_000, 2)]);
    assert_eq!(cell.revision(), 9);
    assert_eq!(
        cell.anchor(20_000, AnchorPolicy::Playhead)
            .map(|a| a.project(1_500)),
        Some(Some(21_500))
    );
    // The old table covered tape [0, 1000), the new one [0, 2000). Frame 2 500 is outside the
    // new table: it must resolve to nothing, not fall back to the old clip start.
    assert!(
        cell.anchor(20_000, AnchorPolicy::Auto).is_none(),
        "Auto 钉住域没有位置证据"
    );
    // The old table covers tape [0, 1000), the new one [0, 2000). Frame 2 500 is outside the new
    // one and must resolve to nothing, not to the old clip start.
    assert!(
        cell.anchor(10_000, AnchorPolicy::Playhead)
            .and_then(|a| a.project(2_500))
            .is_none(),
        "旧片段必须消失"
    );
}

/// A table over capacity is truncated, not overrun.
#[test]
fn a_table_bigger_than_the_capacity_is_truncated() {
    let segments = (0..PROJECT_MAP_SLOTS as i64 + 4)
        .map(|index| segment(index * 100, index * 100 + 100, index * 1_000, 1))
        .collect::<Vec<_>>();
    let cell = cell(&segments);
    assert_eq!(cell.len(), PROJECT_MAP_SLOTS);
    assert!(cell
        .anchor(0, AnchorPolicy::Playhead)
        .and_then(|a| a.project(PROJECT_MAP_SLOTS as i64 * 100 + 10))
        .is_none());
}

/// Pinned `Auto` ignores a `hint` even inside the window; the transport domain takes it.
#[test]
fn a_pinned_auto_cursor_inside_the_clip_is_suppressed_not_an_anchor() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let cell = cell(&[segment(0, 960_000, START, 1)]);
    let cursor = START + 5 * RATE;
    let pinned = cell.alignment_probe(
        cursor,
        AnchorPolicy::Auto,
        None,
        AnchorPositionDomain::Pinned,
        &[],
    );
    assert!(pinned.anchor.is_none(), "钉住域没有位置证据");
    assert!(
        pinned.position_anchor_suppressed,
        "这一块本来会因 hint ∈ 窗口得到 Playhead，必须被域规则压掉"
    );
    let transport = cell.alignment_probe(
        cursor,
        AnchorPolicy::Auto,
        None,
        AnchorPositionDomain::Transport,
        &[],
    );
    assert_eq!(
        transport.anchor.map(|anchor| anchor.source),
        Some(AnchorSource::Playhead),
        "传输域的位置读数仍是位置证据"
    );
    assert!(!transport.position_anchor_suppressed);
}

/// Each policy value is observable; the field uses it to check whether a render also follows
/// the playhead.
#[test]
fn the_policy_switches_the_anchor_source() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let cell = cell(&[segment(0, 960_000, START, 1)]);
    let playhead = START + 5 * RATE;
    assert!(
        cell.anchor(playhead, AnchorPolicy::Auto).is_none(),
        "Auto 在钉住域不拿 hint 当锚"
    );
    assert_eq!(
        cell.anchor(playhead, AnchorPolicy::Playhead)
            .unwrap()
            .source,
        AnchorSource::Playhead
    );
    assert_eq!(
        cell.anchor(playhead, AnchorPolicy::Clip).unwrap().source,
        AnchorSource::Clip
    );
    assert_eq!(
        cell.anchor(playhead, AnchorPolicy::Clip)
            .unwrap()
            .project(0),
        Some(START)
    );
    // Host reading outside the clip: a forced playhead still anchors on the playhead.
    let outside = START - 100_000;
    let forced = cell.anchor(outside, AnchorPolicy::Playhead).unwrap();
    assert_eq!(forced.source, AnchorSource::Playhead);
    assert_eq!(forced.project(0), Some(outside));
}

struct IndexTape {
    origin: i64,
    left: Vec<f32>,
}

impl crate::tape_index::TapeSamples for IndexTape {
    fn origin(&self) -> i64 {
        self.origin
    }
    fn left(&self) -> &[f32] {
        &self.left
    }
    fn right(&self) -> &[f32] {
        &[]
    }
    fn covered(&self) -> &[std::ops::Range<i64>] {
        &[]
    }
}

fn map_test_noise(frames: usize, seed: u64) -> Vec<f32> {
    let mut state = seed | 1;
    (0..frames)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 40) as f32 / (1_u64 << 24) as f32) - 0.5
        })
        .collect()
}

/// A content origin has no end: the segment table answers per frame (several segments, holes).
#[test]
fn the_anchor_origin_uses_the_map_for_multiple_segments() {
    let cell = cell(&[
        segment(0, 1_000, 10_000, 1),
        segment(1_000, 2_000, 20_000, 1),
    ]);
    let origin = AnchorOrigin {
        project_zero: 9_000,
        take: 1,
        source: AnchorSource::Content,
    };
    assert_eq!(cell.project_frame_for_origin(&origin, 1_000), Some(10_000));
    assert_eq!(cell.project_frame_for_origin(&origin, 1_999), Some(10_999));
    assert_eq!(cell.project_frame_for_origin(&origin, 2_000), None);
    // The hole is not covered, but the next segment still is.
    assert_eq!(cell.project_frame_for_origin(&origin, 11_000), Some(20_000));
    assert_eq!(cell.project_frame_for_origin(&origin, 11_999), Some(20_999));
    assert_eq!(cell.project_frame_for_origin(&origin, 12_000), None);
}

/// A unique block names its own zero, without `hint` or a segment boundary.
#[test]
fn a_unique_interior_block_yields_its_zero_candidate() {
    let left = map_test_noise(48_000, 17);
    let cell = ProjectMapCell::default();
    cell.publish(1, &[segment(0, 48_000, 0, 1)]);
    let probe = Arc::new(
        crate::tape_index::TapeProbe::new(Arc::new(IndexTape {
            origin: 0,
            left: left.clone(),
        }))
        .expect("tape probe"),
    );
    cell.publish_probe(Some(probe));
    let outcome = cell.alignment_probe(
        1_000_000,
        AnchorPolicy::Auto,
        Some(ProbeBlock {
            left: &left[24_000..24_000 + 960],
            right: &[],
            frames_before: 24_000,
        }),
        AnchorPositionDomain::Pinned,
        &[],
    );
    assert_eq!(outcome.block_candidates.candidate_count(), 1);
    assert_eq!(outcome.block_candidates.candidates()[0].zero, 0);
    assert!(outcome.anchor.is_none());
}

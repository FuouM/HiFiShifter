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

/// Invariant: when the host reading falls outside the clip, the project position follows
/// the clip.
///
/// Field case: clip start 28.000 s (1 344 000 frames), host `projectTimeSamples` left at
/// 893 720 by VEGAS. The anchor must be 1 344 000, not 893 720 and not 0.
#[test]
fn project_position_follows_the_clip_when_the_playhead_is_outside_it() {
    const RATE: i64 = 48_000;
    let cell = cell(&[segment(0, 1_581_056, 28 * RATE, 1)]);
    let anchor = cell
        .anchor(893_720, AnchorPolicy::Auto)
        .expect("必须有锚点");
    assert_eq!(anchor.source, AnchorSource::Clip);
    assert_eq!(anchor.project(0), Some(28 * RATE));
    assert_eq!(anchor.project(RATE), Some(29 * RATE));
    // A host reading outside the window is a useless number: it takes no part.
    assert_eq!(
        cell.anchor(0, AnchorPolicy::Auto).map(|a| a.project(0)),
        Some(Some(28 * RATE))
    );
}

/// Invariant: when the host reading is a playhead inside the clip, the anchor follows it.
///
/// Field case, VEGAS preview: clip at 15.000 s, playhead at 33.625 s (1 614 000), pre-roll
/// feeds 9 040 frames from the playhead. Anchoring feed 0 at the clip start (round 5) made
/// the pre-roll read `[15.000, 15.188]` while the host played `[33.625, 33.813]`, so the user
/// heard the clip start's processing until kPlaying rose.
#[test]
fn a_preview_that_starts_mid_item_anchors_on_the_playhead() {
    const RATE: i64 = 48_000;
    const CLIP_START: i64 = 15 * RATE;
    const PLAYHEAD: i64 = 1_614_000; // 33.625 s
    let cell = cell(&[segment(0, 1_568_768, CLIP_START, 1)]);
    let anchor = cell
        .anchor(PLAYHEAD, AnchorPolicy::Auto)
        .expect("必须有锚点");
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
    let playhead = cell.anchor(START, AnchorPolicy::Auto).unwrap();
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
    let anchor = cell.anchor(5_000, AnchorPolicy::Auto).expect("必须有锚点");
    assert!(anchor.project(960).is_none(), "片段末尾之外没有映射");
    assert!(anchor.project(-1).is_none(), "负的喂入帧没有意义");
    let before = cell.anchor(-1, AnchorPolicy::Auto).expect("必须有锚点");
    assert_eq!(before.source, AnchorSource::Clip);
    assert!(before.project(-1).is_none());
}

/// Multiple takes: the segment containing the host reading wins; outside all of them, the
/// earliest segment in the project is used.
#[test]
fn the_hint_disambiguates_two_takes() {
    // Both takes' tape frames start at 0 (one source each); project positions differ.
    let cell = cell(&[segment(0, 1_000, 10_000, 1), segment(0, 1_000, 40_000, 2)]);
    let second = cell.anchor(40_500, AnchorPolicy::Auto).unwrap();
    assert_eq!(second.take, 2, "读数在第二片里，必须选第二片");
    assert_eq!(second.source, AnchorSource::Playhead);
    assert_eq!(second.project(0), Some(40_500));

    let first = cell.anchor(10_500, AnchorPolicy::Auto).unwrap();
    assert_eq!(first.take, 1);
    assert_eq!(first.project(0), Some(10_500));

    let fallback = cell.anchor(0, AnchorPolicy::Auto).unwrap();
    assert_eq!(fallback.take, 1, "读数落在两片之外时按工程顺序取最早的一片");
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
        cell.anchor(20_000, AnchorPolicy::Auto)
            .map(|a| a.project(1_500)),
        Some(Some(21_500))
    );
    // The old table covered tape [0, 1000), the new one [0, 2000). Frame 2 500 is outside the
    // new table: it must resolve to nothing, not fall back to the old clip start.
    assert!(
        cell.anchor(10_000, AnchorPolicy::Auto)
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
        .anchor(0, AnchorPolicy::Auto)
        .and_then(|a| a.project(PROJECT_MAP_SLOTS as i64 * 100 + 10))
        .is_none());
}

/// Each policy value is observable; the field uses it to check whether a render also follows
/// the playhead.
#[test]
fn the_policy_switches_the_anchor_source() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let cell = cell(&[segment(0, 960_000, START, 1)]);
    let playhead = START + 5 * RATE;
    assert_eq!(
        cell.anchor(playhead, AnchorPolicy::Auto).unwrap().source,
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

use super::*;
use crate::param_blocks::types::{BlockGeometry, BlockLabel, UserParamBlock};
use crate::state::TimelineState;

fn timeline(start_sec: f64, source_start_sec: f64) -> TimelineState {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"root","name":"Root","order":0}],
            "clips":[{
                "id":"clip","track_id":"root","name":"clip","start_sec":start_sec,"length_sec":2.0,
                "takes":[{"id":"take","source_path":"a.wav","source_start_sec":source_start_sec,
                    "source_end_sec":source_start_sec + 2.0,
                    "syllable_analysis":{"algorithm":"test","algorithmVersion":1,"sourceDigest":"d","analyzedWindowSec":[0.0,4.0],
                        "sourceSpansSec":[{"startSec":0.0,"endSec":0.5},{"startSec":0.5,"endSec":1.0}]}}]
            }],
            "project_sec":4,"bpm":120
        })).unwrap();
    timeline.clips[0].normalize_takes();
    timeline
}

fn merged_edits() -> ParamBlockEditSet {
    ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![UserParamBlock {
            id: "merged".into(),
            geometry: BlockGeometry::Take {
                members: vec![
                    TakeSpan {
                        clip_id: "clip".into(),
                        take_id: "take".into(),
                        cycle: 0,
                        source_start_sec: 0.0,
                        source_end_sec: 0.5,
                        syllable_id: Some("span:take:0:0".into()),
                        label: BlockLabel::Syllable,
                    },
                    TakeSpan {
                        clip_id: "clip".into(),
                        take_id: "take".into(),
                        cycle: 0,
                        source_start_sec: 0.5,
                        source_end_sec: 1.0,
                        syllable_id: Some("span:take:1:500".into()),
                        label: BlockLabel::Syllable,
                    },
                ],
            },
            deleted: false,
            manual: false,
            value: None,
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
    }
}

#[test]
fn compose_keeps_the_left_cut_block_at_clip_start() {
    let mut song = timeline(2.0, 1.0);
    song.clips[0].takes[0].syllable_analysis = Some(crate::pitch_analysis::TakeSyllableAnalysis {
        algorithm: "test".into(),
        algorithm_version: 1,
        source_digest: "d".into(),
        source_spans_sec: vec![crate::pitch_analysis::SyllableSpan {
            start_sec: 1.0,
            end_sec: 1.5,
            midi_note: Some(60.0),
            event_id: Some(crate::pitch_analysis::source_event_id(1.0, 1.5)),
        }],
        analyzed_window_sec: [1.0, 3.0],
    });
    let view = compose_param_block_view(&song, "root", &ParamBlockEditSet::default(), 5.0).unwrap();
    assert_eq!(view.blocks[0].start_frame, 400);
    assert_eq!(view.blocks[0].end_frame_exclusive, 500);
    assert_eq!(view.blocks[0].source_note, Some(60.0));
}

fn loop_left_trim_timeline() -> TimelineState {
    let mut song = timeline(0.3, 0.3);
    song.clips[0].length_sec = 3.7;
    song.clips[0].loop_enabled = true;
    song.clips[0].loop_period_sec = Some(4.0);
    let take = &mut song.clips[0].takes[0];
    take.source_end_sec = 4.0;
    take.loop_enabled = true;
    take.duration_sec = Some(4.0);
    take.syllable_analysis = Some(crate::pitch_analysis::TakeSyllableAnalysis {
        algorithm: "test".into(),
        algorithm_version: 1,
        source_digest: "d".into(),
        source_spans_sec: vec![crate::pitch_analysis::SyllableSpan {
            start_sec: 0.2,
            end_sec: 0.6,
            midi_note: Some(60.0),
            event_id: Some(crate::pitch_analysis::source_event_id(0.2, 0.6)),
        }],
        analyzed_window_sec: [0.0, 4.0],
    });
    song
}

#[test]
fn loop_left_trim_keeps_base_block_at_clip_edge() {
    let song = loop_left_trim_timeline();
    let view = compose_param_block_view(&song, "root", &ParamBlockEditSet::default(), 5.0).unwrap();
    assert_eq!(view.blocks.len(), 1);
    assert_eq!(view.blocks[0].start_frame, 60);
    assert_eq!(view.blocks[0].end_frame_exclusive, 120);
    assert!(view.blocks[0].cut_start);
    assert_eq!(view.blocks[0].source_note, Some(60.0));
}

#[test]
fn loop_left_trim_keeps_user_block_at_clip_edge() {
    let song = loop_left_trim_timeline();
    let edits = ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![UserParamBlock {
            id: "trimmed-user".into(),
            geometry: BlockGeometry::Take {
                members: vec![TakeSpan {
                    clip_id: "clip".into(),
                    take_id: "take".into(),
                    cycle: 0,
                    source_start_sec: 0.2,
                    source_end_sec: 0.6,
                    syllable_id: None,
                    label: BlockLabel::Manual,
                }],
            },
            deleted: false,
            manual: true,
            value: Some(60.0),
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
    };
    let view = compose_param_block_view(&song, "root", &edits, 5.0).unwrap();
    let user: Vec<_> = view
        .blocks
        .iter()
        .filter(|block| block.user_block_id.as_deref() == Some("trimmed-user"))
        .collect();
    assert_eq!(user.len(), 1);
    assert_eq!(user[0].start_frame, 60);
    assert_eq!(user[0].end_frame_exclusive, 120);
    assert!(user[0].cut_start);
}

#[test]
fn overlapping_spans_trim_the_later_start_instead_of_dropping_it() {
    let base = super::super::base::base_blocks_for_root(&timeline(0.0, 0.0), "root", 5.0);
    assert_eq!(base.len(), 2);
    let mut song = timeline(0.0, 0.0);
    song.clips[0].takes[0].syllable_analysis = Some(crate::pitch_analysis::TakeSyllableAnalysis {
        algorithm: "test".into(),
        algorithm_version: 1,
        source_digest: "d".into(),
        source_spans_sec: vec![
            crate::pitch_analysis::SyllableSpan {
                start_sec: 0.0,
                end_sec: 0.6,
                midi_note: None,
                event_id: Some(crate::pitch_analysis::source_event_id(0.0, 0.6)),
            },
            crate::pitch_analysis::SyllableSpan {
                start_sec: 0.4,
                end_sec: 0.9,
                midi_note: None,
                event_id: Some(crate::pitch_analysis::source_event_id(0.4, 0.9)),
            },
        ],
        analyzed_window_sec: [0.0, 2.0],
    });
    let normalized = super::super::base::base_blocks_for_root(&song, "root", 5.0);
    assert_eq!(normalized.len(), 2);
    assert_eq!(normalized[0].span.source_start_sec, 0.0);
    assert_eq!(normalized[0].span.source_end_sec, 0.6);
    assert_eq!(normalized[1].span.source_start_sec, 0.6);
    assert_eq!(normalized[1].span.source_end_sec, 0.9);
}

#[test]
fn one_frame_base_remainder_keeps_an_editable_source_interval() {
    let mut timeline = timeline(0.0, 0.0);
    timeline.clips[0].normalize_takes();
    timeline.clips[0].takes[0].syllable_analysis =
        Some(crate::pitch_analysis::TakeSyllableAnalysis {
            algorithm: "test".into(),
            algorithm_version: 1,
            source_digest: "d".into(),
            source_spans_sec: vec![crate::pitch_analysis::SyllableSpan {
                start_sec: 0.0,
                end_sec: 0.4,
                midi_note: Some(64.0),
                event_id: Some(crate::pitch_analysis::source_event_id(0.0, 0.4)),
            }],
            analyzed_window_sec: [0.0, 2.0],
        });
    let edits = ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![UserParamBlock {
            id: "cover".into(),
            geometry: BlockGeometry::Root {
                span: super::super::types::RootSpan {
                    start_sec: 0.0,
                    end_sec: 0.396,
                },
            },
            deleted: false,
            manual: false,
            value: None,
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
    };
    let view = compose_param_block_view(&timeline, "root", &edits, 5.0).unwrap();
    let remainder = view
        .blocks
        .iter()
        .find(|block| {
            block.kind == ProjectedBlockKind::Base
                && block.end_frame_exclusive - block.start_frame == 1
        })
        .expect("one-frame base remainder");
    assert!(remainder.members[0].source_end_sec > remainder.members[0].source_start_sec);
    assert_eq!(remainder.source_note, Some(64.0));
}

#[test]
fn full_base_cover_only_suppresses_the_range_it_still_covers() {
    let mut song = timeline(0.0, 0.0);
    song.clips[0].takes[0].syllable_analysis = Some(crate::pitch_analysis::TakeSyllableAnalysis {
        algorithm: "test".into(),
        algorithm_version: 1,
        source_digest: "d".into(),
        source_spans_sec: vec![crate::pitch_analysis::SyllableSpan {
            start_sec: 0.9,
            end_sec: 1.6,
            midi_note: None,
            event_id: Some(crate::pitch_analysis::source_event_id(0.9, 1.6)),
        }],
        analyzed_window_sec: [0.0, 2.0],
    });
    let edits = ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![UserParamBlock {
            id: "partial".into(),
            geometry: BlockGeometry::Take {
                members: vec![TakeSpan {
                    clip_id: "clip".into(),
                    take_id: "take".into(),
                    cycle: 0,
                    source_start_sec: 0.5,
                    source_end_sec: 1.2,
                    syllable_id: None,
                    label: BlockLabel::Syllable,
                }],
            },
            deleted: false,
            manual: false,
            value: None,
            transition_out_sec: None,
            created_seq: 1,
            base_cover: Some(BaseCover {
                spans: vec![TakeSpan {
                    clip_id: "clip".into(),
                    take_id: "take".into(),
                    cycle: 0,
                    source_start_sec: 0.5,
                    source_end_sec: 1.2,
                    syllable_id: None,
                    label: BlockLabel::Syllable,
                }],
                full: true,
            }),
        }],
    };
    let view = compose_param_block_view(&song, "root", &edits, 5.0).unwrap();
    assert!(view
        .blocks
        .iter()
        .any(|block| block.kind == ProjectedBlockKind::Base && block.start_frame == 240));
}

#[test]
fn base_blocks_follow_slip_and_merge_suppresses_base() {
    let song = timeline(0.0, 0.0);
    let base = compose_param_block_view(&song, "root", &ParamBlockEditSet::default(), 5.0).unwrap();
    assert_eq!(base.blocks.len(), 2);
    assert!(base
        .blocks
        .iter()
        .all(|block| block.kind == ProjectedBlockKind::Base));

    let merged = compose_param_block_view(&song, "root", &merged_edits(), 5.0).unwrap();
    assert_eq!(merged.blocks.len(), 1);
    // Two adjacent members compose one run: a geometric fact, not a reversible group (it can still
    // be split / stretched), so `kind` must be `User` (see `ProjectedBlockKind`).
    assert_eq!(merged.blocks[0].kind, ProjectedBlockKind::User);
    assert_eq!(merged.blocks[0].start_frame, 0);
    assert_eq!(merged.blocks[0].end_frame_exclusive, 200);

    // Alt+Slip changes only the source window: Clip at 1.0 s, source window slid to 0.5 s, merged
    // block members +0.5 s as a whole, so the projection lands on project 1.0..2.0.
    let slipped = timeline(1.0, 0.5);
    let mut edits = merged_edits();
    if let BlockGeometry::Take { members } = &mut edits.blocks[0].geometry {
        for member in members {
            member.source_start_sec += 0.5;
            member.source_end_sec += 0.5;
        }
    }
    let shifted = compose_param_block_view(&slipped, "root", &edits, 5.0).unwrap();
    assert_eq!(shifted.blocks.len(), 1);
    assert_eq!(shifted.blocks[0].start_frame, 200);
    assert_eq!(shifted.blocks[0].end_frame_exclusive, 400);
}

fn crossing_timeline(reverse: bool) -> TimelineState {
    let mut a = serde_json::json!({
        "id":"A","track_id":"root","name":"A","start_sec":0.0,"length_sec":2.0,
        "takes":[{"id":"take-a","source_path":"a.wav","source_start_sec":0.0,
            "source_end_sec":2.0,
            "syllable_analysis":{"algorithm":"test","algorithmVersion":1,"sourceDigest":"a","analyzedWindowSec":[0.0,4.0],
                "sourceSpansSec":[{"startSec":0.0,"endSec":0.5},{"startSec":0.5,"endSec":1.0}]}}]
    });
    let mut b = serde_json::json!({
        "id":"B","track_id":"root","name":"B","start_sec":0.2,"length_sec":1.0,
        "takes":[{"id":"take-b","source_path":"b.wav","source_start_sec":0.0,
            "source_end_sec":1.0,
            "syllable_analysis":{"algorithm":"test","algorithmVersion":1,"sourceDigest":"b","analyzedWindowSec":[0.0,4.0],
                "sourceSpansSec":[{"startSec":0.0,"endSec":0.5}]}}]
    });
    let clips = if reverse {
        vec![b.take(), a.take()]
    } else {
        vec![a.take(), b.take()]
    };
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"root","name":"Root","order":0}],
        "clips": clips,
        "project_sec":4,"bpm":120
    }))
    .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    timeline
}

#[test]
fn crossing_clip_order_is_independent_of_storage_order() {
    let ab = compose_param_block_view(
        &crossing_timeline(false),
        "root",
        &ParamBlockEditSet::default(),
        5.0,
    )
    .unwrap();
    let ba = compose_param_block_view(
        &crossing_timeline(true),
        "root",
        &ParamBlockEditSet::default(),
        5.0,
    )
    .unwrap();
    let ranges = |view: &ParamBlockView| {
        view.blocks
            .iter()
            .map(|block| (block.start_frame, block.end_frame_exclusive))
            .collect::<Vec<_>>()
    };
    assert_eq!(ranges(&ab), vec![(0, 40), (40, 140), (140, 200)]);
    assert_eq!(ranges(&ab), ranges(&ba));
    assert_eq!(
        super::super::layout::layout_key(&crossing_timeline(false), "root", 5.0),
        super::super::layout::layout_key(&crossing_timeline(true), "root", 5.0)
    );
    assert!(validate_view(&ab).is_ok());
}

#[test]
fn deleted_tombstone_hides_base_without_showing_a_block() {
    let song = timeline(0.0, 0.0);
    let edits = ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![UserParamBlock {
            id: "tomb".into(),
            geometry: BlockGeometry::Take {
                members: vec![TakeSpan {
                    clip_id: "clip".into(),
                    take_id: "take".into(),
                    cycle: 0,
                    source_start_sec: 0.0,
                    source_end_sec: 0.5,
                    syllable_id: Some("span:take:0:0".into()),
                    label: BlockLabel::Syllable,
                }],
            },
            deleted: true,
            manual: false,
            value: None,
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
    };
    let view = compose_param_block_view(&song, "root", &edits, 5.0).unwrap();
    assert_eq!(view.blocks.len(), 1);
    assert_eq!(view.blocks[0].start_frame, 100);
}

#[test]
fn root_block_is_absolute_and_does_not_follow_slip() {
    let song = timeline(0.0, 0.0);
    let edits = ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![UserParamBlock {
            id: "root".into(),
            geometry: BlockGeometry::Root {
                span: crate::param_blocks::types::RootSpan {
                    start_sec: 1.0,
                    end_sec: 2.0,
                },
            },
            deleted: false,
            manual: true,
            value: Some(60.0),
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
    };
    let view = compose_param_block_view(&song, "root", &edits, 5.0).unwrap();
    let manual = view
        .blocks
        .iter()
        .find(|block| block.kind == ProjectedBlockKind::Manual)
        .unwrap();
    assert_eq!(manual.start_frame, 200);
    assert_eq!(manual.end_frame_exclusive, 400);
}

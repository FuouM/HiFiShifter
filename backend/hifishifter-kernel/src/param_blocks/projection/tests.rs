use super::*;
use crate::state::Clip;

fn clip(json: serde_json::Value) -> Clip {
    let mut clip: Clip = serde_json::from_value(json).unwrap();
    clip.normalize_takes();
    clip
}

fn span(start: f64, end: f64) -> TakeSpan {
    TakeSpan {
        clip_id: "clip".into(),
        take_id: "take".into(),
        cycle: 0,
        source_start_sec: start,
        source_end_sec: end,
        syllable_id: None,
        label: super::super::types::BlockLabel::Syllable,
    }
}

#[test]
fn project_span_keeps_one_frame_for_a_sub_frame_left_overlap() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":2.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":1.0,
            "source_end_sec":3.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let intervals = project_span(&projection, &span(0.5, 1.001), 5.0);
    assert_eq!(intervals.len(), 1);
    assert_eq!(intervals[0].start_frame, 0);
    assert_eq!(intervals[0].end_frame_exclusive, 1);
    assert!(intervals[0].cut_start);
}

#[test]
fn project_span_marks_left_cut_forward_and_reverse() {
    let forward = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":1.0,
            "source_end_sec":2.0}]
    }));
    let interval = project_span(
        &ClipProjection::from_clip(&forward).unwrap(),
        &span(0.6, 1.4),
        5.0,
    )[0];
    assert!(interval.cut_start);
    assert!(!interval.cut_end);
    let reverse = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":1.0,
        "reversed":true,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.0,
            "source_end_sec":2.0,"reversed":true}]
    }));
    let reversed = project_span(
        &ClipProjection::from_clip(&reverse).unwrap(),
        &span(1.6, 2.4),
        5.0,
    )[0];
    assert!(reversed.cut_start);
}

#[test]
fn loop_analysis_window_is_the_audible_ring() {
    let ring = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,
        "loop_enabled":true,"loop_period_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.0,
            "source_end_sec":1.0,"loop_enabled":true,"duration_sec":1.0}]
    }));
    assert_eq!(
        ClipProjection::from_clip(&ring)
            .unwrap()
            .audible_source_window(),
        (0.0, 1.0)
    );
    let section = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,
        "loop_enabled":true,"loop_period_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.25,
            "source_end_sec":1.25,"loop_enabled":true,"duration_sec":4.0}]
    }));
    let section_projection = ClipProjection::from_clip(&section).unwrap();
    assert_eq!(section_projection.audible_source_window(), (0.25, 1.25));
}

#[test]
fn reversed_section_loop_window_descends_from_the_anchor() {
    // Reversed section loop: anchor at the window end, ring extends downward from it, matching
    // source_at_projected_frame / take_geometry / mixdown.
    let section = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,
        "reversed":true,"loop_enabled":true,"loop_period_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.25,
            "source_end_sec":1.25,"reversed":true,"loop_enabled":true,"duration_sec":4.0}]
    }));
    let projection = ClipProjection::from_clip(&section).unwrap();
    assert_eq!(projection.audible_source_window(), (0.25, 1.25));
    // A cycle past the source start wraps the whole media ring: it descends below 0.
    let wrapped = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,
        "reversed":true,"loop_enabled":true,"loop_period_sec":2.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.0,
            "source_end_sec":1.0,"reversed":true,"loop_enabled":true,"duration_sec":4.0}]
    }));
    let wrapped_projection = ClipProjection::from_clip(&wrapped).unwrap();
    assert_eq!(wrapped_projection.audible_source_window(), (0.0, 4.0));
}

#[test]
fn audible_window_follows_rate_and_direction() {
    let forward = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":2.0,
        "playback_rate":1.0,"clip_playback_rate":2.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.5,
            "source_end_sec":8.0,"playback_rate":1.0}]
    }));
    assert_eq!(
        ClipProjection::from_clip(&forward)
            .unwrap()
            .audible_source_window(),
        (0.5, 4.5)
    );
    let reverse = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":2.0,
        "reversed":true,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.0,
            "source_end_sec":4.0,"reversed":true}]
    }));
    assert_eq!(
        ClipProjection::from_clip(&reverse)
            .unwrap()
            .audible_source_window(),
        (2.0, 4.0)
    );
}

#[test]
fn a_sub_frame_sliver_at_the_clip_end_stays_inside_the_clip() {
    // Overlap [2.9995, 3.0] rounds to the clip's last frame at both ends: the non-loop path
    // must not promote it to [visible_end, visible_end+1), which would draw a frame outside
    // the clip and collide with the next clip's first block in validate_view (the loop path
    // already guards this with start < visible_end).
    let edge = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":2.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":1.0,"source_end_sec":3.0}]
    }));
    let projection = ClipProjection::from_clip(&edge).unwrap();
    assert!(project_span(&projection, &span(2.9995, 3.5), 5.0).is_empty());
    // A sub-frame sliver at the left edge is kept (the fabricated frame is inside the range).
    let sliver = project_span(&projection, &span(1.0, 1.0004), 5.0);
    assert_eq!(sliver.len(), 1);
    assert_eq!(
        (sliver[0].start_frame, sliver[0].end_frame_exclusive),
        (0, 1)
    );
}

#[test]
fn forward_slip_and_rate_move_the_block() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":2.0,"length_sec":2.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":1.0,"source_end_sec":3.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    assert_eq!(
        project_span(&projection, &span(1.2, 1.7), 5.0)[0].start_frame,
        440
    );
    let mut slipped = clip.clone();
    slipped.takes[0].source_start_sec = 1.5;
    slipped.takes[0].source_end_sec = 3.5;
    let take = slipped.takes[0].clone();
    take.apply_to_clip(&mut slipped);
    let projection = ClipProjection::from_clip(&slipped).unwrap();
    assert_eq!(
        project_span(&projection, &span(1.7, 2.2), 5.0)[0].start_frame,
        440
    );
}

#[test]
fn reverse_mirrors_and_round_trips() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":2.0,"reversed":true,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.0,"source_end_sec":2.0,"reversed":true}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let interval = project_span(&projection, &span(0.2, 0.6), 5.0)[0];
    assert_eq!(interval.start_frame, 280);
    let source = inverse_project(&projection, interval.start_frame, 0, 5.0).unwrap();
    assert!((source - 0.6).abs() < 0.01, "{source}");
}

#[test]
fn inverse_loop_wrap_stays_inside_the_member() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":8.0,
        "loop_enabled":true,"loop_period_sec":2.27,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.266,
            "source_end_sec":2.27,"loop_enabled":true,"duration_sec":2.27}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let span = span(0.046, 0.252);
    let intervals = project_span(&projection, &span, 5.0);
    assert_eq!(intervals[0].start_frame, 410);
    assert_eq!(intervals[0].end_frame_exclusive, 451);
    for frame in intervals[0].start_frame..=intervals[0].end_frame_exclusive {
        let source = inverse_project(&projection, frame, intervals[0].cycle, 5.0).unwrap();
        assert!(
            (0.0459..=0.2521).contains(&source),
            "frame {frame} -> {source}"
        );
    }
}

#[test]
fn loop_anchor_crossing_keeps_head_in_current_cycle() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":8.0,
        "loop_enabled":true,"loop_period_sec":2.27,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.266,
            "source_end_sec":2.27,"loop_enabled":true,"duration_sec":2.27}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let intervals = project_span(&projection, &span(0.2, 0.4), 5.0);
    let got: Vec<(u32, u32, bool, bool)> = intervals
        .iter()
        .map(|interval| {
            (
                interval.start_frame,
                interval.end_frame_exclusive,
                interval.cut_start,
                interval.cut_end,
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (0, 27, true, false),
            (441, 454, false, true),
            (454, 481, true, false),
            (895, 908, false, true),
            (908, 935, true, false),
            (1349, 1362, false, true),
            (1362, 1389, true, false),
        ]
    );
}

#[test]
fn loop_left_trim_short_clip_keeps_first_note() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.3,"length_sec":3.7,
        "loop_enabled":true,"loop_period_sec":4.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.3,
            "source_end_sec":4.0,"loop_enabled":true,"duration_sec":4.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let intervals = project_span(&projection, &span(0.2, 0.6), 5.0);
    assert_eq!(intervals.len(), 1);
    assert_eq!(intervals[0].start_frame, 60);
    assert_eq!(intervals[0].end_frame_exclusive, 120);
    assert!(intervals[0].cut_start);
    assert!(!intervals[0].cut_end);
}

#[test]
fn loop_anchor_at_exact_span_edges_does_not_split() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,
        "loop_enabled":true,"loop_period_sec":4.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.3,
            "source_end_sec":4.0,"loop_enabled":true,"duration_sec":4.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let start = project_span(&projection, &span(0.3, 0.6), 5.0);
    assert_eq!(start.len(), 1);
    assert_eq!(
        (start[0].start_frame, start[0].end_frame_exclusive),
        (0, 60)
    );
    assert!(!start[0].cut_start && !start[0].cut_end);
    let end = project_span(&projection, &span(0.2, 0.3), 5.0);
    assert_eq!(end.len(), 1);
    assert_eq!((end[0].start_frame, end[0].end_frame_exclusive), (780, 800));
    assert!(!end[0].cut_start && !end[0].cut_end);
}

#[test]
fn loop_sub_frame_head_survives_as_one_frame() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":1.0,
        "loop_enabled":true,"loop_period_sec":4.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.3,
            "source_end_sec":4.0,"loop_enabled":true,"duration_sec":4.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let intervals = project_span(&projection, &span(0.2999, 0.3002), 5.0);
    assert_eq!(intervals.len(), 1);
    assert_eq!(
        (intervals[0].start_frame, intervals[0].end_frame_exclusive),
        (0, 1)
    );
    assert!(intervals[0].cut_start);
}

#[test]
fn section_loop_anchor_crossing_uses_the_section_cycle() {
    // SECTION loop: period 1s is shorter than the 4s media; the anchor still counts from
    // source_start.
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,
        "loop_enabled":true,"loop_period_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.25,
            "source_end_sec":1.25,"loop_enabled":true,"duration_sec":4.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let intervals = project_span(&projection, &span(0.2, 0.4), 5.0);
    let got: Vec<(u32, u32)> = intervals
        .iter()
        .map(|interval| (interval.start_frame, interval.end_frame_exclusive))
        .collect();
    assert_eq!(
        got,
        vec![
            (0, 30),
            (190, 200),
            (200, 230),
            (390, 400),
            (400, 430),
            (590, 600),
            (600, 630),
            (790, 800),
        ]
    );
    assert!(intervals[0].cut_start);
    assert!(intervals[1].cut_end);
}

#[test]
fn reversed_loop_anchor_crossing_keeps_both_fragments() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":2.0,
        "reversed":true,"loop_enabled":true,"loop_period_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.25,
            "source_end_sec":1.25,"reversed":true,"loop_enabled":true,
            "duration_sec":4.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let intervals = project_span(&projection, &span(1.0, 1.5), 5.0);
    let got: Vec<(u32, u32, bool, bool)> = intervals
        .iter()
        .map(|interval| {
            (
                interval.start_frame,
                interval.end_frame_exclusive,
                interval.cut_start,
                interval.cut_end,
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (0, 50, true, false),
            (150, 200, false, true),
            (200, 250, true, false),
            (350, 400, false, true),
        ]
    );
}

#[test]
fn project_span_starts_at_the_span_cycle_for_user_members() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,
        "loop_enabled":true,"loop_period_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.0,
            "source_end_sec":1.0,"loop_enabled":true,"duration_sec":1.0}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let mut member = span(0.2, 0.4);
    member.cycle = 2;
    let intervals = project_span(&projection, &member, 5.0);
    assert_eq!(intervals.len(), 2);
    assert_eq!(intervals[0].cycle, 2);
    assert_eq!(intervals[0].start_frame, 440);
    assert_eq!(intervals[1].cycle, 3);
}

#[test]
fn loop_emits_each_cycle() {
    let clip = clip(serde_json::json!({
        "id":"clip","track_id":"root","name":"c","start_sec":0.0,"length_sec":4.0,"loop_enabled":true,
        "loop_period_sec":1.0,
        "takes":[{"id":"take","source_path":"a","source_start_sec":0.0,"source_end_sec":1.0,"loop_enabled":true}]
    }));
    let projection = ClipProjection::from_clip(&clip).unwrap();
    let intervals = project_span(&projection, &span(0.2, 0.4), 5.0);
    assert_eq!(intervals.len(), 4);
    assert_eq!(intervals[0].start_frame, 40);
    assert_eq!(intervals[3].cycle, 3);
}

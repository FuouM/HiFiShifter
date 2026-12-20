use super::*;
use crate::editor::SelectionFrameRange;

fn window(ranges: &[(usize, usize)]) -> ParamSelectionWindow {
    ParamSelectionWindow::new(
        Some(
            ranges
                .iter()
                .map(|(start_frame, frame_count)| SelectionFrameRange {
                    start_frame: *start_frame,
                    frame_count: *frame_count,
                })
                .collect(),
        ),
        None,
        None,
    )
}

fn point(time_sec: f64, value: f32) -> PastePoint {
    PastePoint {
        time_sec,
        value,
        disabled: false,
    }
}

#[test]
fn adjacent_enabled_anchors_are_linearly_filled() {
    // 10 ms per frame: anchors at 0 s / 50 ms -> 6 frames, the 4 in between linearly filled.
    let plan = plan_paste(
        &[point(0.0, 60.0), point(0.05, 70.0)],
        10.0,
        &ParamSelectionWindow::default(),
        100,
    );
    assert_eq!(plan.start_frame, 0);
    assert_eq!(plan.values.len(), 6);
    assert!(plan.present.iter().all(|present| *present));
    assert_eq!(plan.updated, 2);
    assert_eq!(plan.filled, 4);
    assert!((plan.values[2] - 64.0).abs() < 1e-3);
}

#[test]
fn a_disabled_point_keeps_the_original_value() {
    let plan = plan_paste(
        &[
            point(0.0, 60.0),
            PastePoint {
                time_sec: 0.02,
                value: 0.0,
                disabled: true,
            },
            point(0.04, 64.0),
        ],
        10.0,
        &ParamSelectionWindow::default(),
        100,
    );
    assert_eq!(plan.updated, 3);
    assert!(!plan.present[2], "disabled 帧必须回到基线，而不是写 0");
    assert_eq!(plan.filled, 0, "禁用点两侧不得补帧");
}

#[test]
fn a_paste_respects_multi_range_gaps() {
    // Selection [0,3) ∪ [10,13): 4 ms per frame, anchors at 0/12 ms.
    let plan = plan_paste(
        &[point(0.0, 60.0), point(0.048, 72.0)],
        4.0,
        &window(&[(0, 3), (10, 3)]),
        100,
    );
    assert_eq!(plan.start_frame, 0);
    assert_eq!(plan.values.len(), 13);
    assert!(plan.present[..3].iter().all(|present| *present));
    assert!(
        plan.present[3..10].iter().all(|present| !*present),
        "断层必须保持原值"
    );
    assert!(plan.present[10..13].iter().all(|present| *present));
    // Two frames filled in each range; no interpolated frame may be written in the gap 3..10.
    assert_eq!(plan.filled, 4, "只在两段内补帧，断层内不补");
}

#[test]
fn the_first_point_aligns_to_the_selection_start() {
    // Anchors start at 1.0 s; the first range starts at frame 500 -> the first point lands on 500.
    let plan = plan_paste(
        &[point(1.0, 60.0), point(1.05, 70.0)],
        10.0,
        &window(&[(500, 100)]),
        10_000,
    );
    assert_eq!(plan.start_frame, 500);
    assert_eq!(plan.values.len(), 6);
}

#[test]
fn points_outside_every_range_are_dropped() {
    let plan = plan_paste(
        &[point(0.0, 60.0), point(0.5, 70.0)],
        10.0,
        &window(&[(0, 5)]),
        100,
    );
    assert_eq!(plan.start_frame, 0);
    assert_eq!(plan.values.len(), 1);
    assert_eq!(plan.updated, 1);
}

#[test]
fn an_empty_input_produces_no_write() {
    assert!(plan_paste(&[], 10.0, &ParamSelectionWindow::default(), 100).is_empty());
    assert!(plan_paste(
        &[point(0.0, 60.0)],
        0.0,
        &ParamSelectionWindow::default(),
        100
    )
    .is_empty());
}

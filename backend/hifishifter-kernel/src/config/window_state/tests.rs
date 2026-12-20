use super::{
    centered_position, clamp_size_to_bounds, merge_window_state, overlap_size,
    sanitize_window_state, PhysicalRect, WindowState, MIN_VISIBLE_OVERLAP_H, MIN_VISIBLE_OVERLAP_W,
};

#[test]
fn sanitize_window_state_rejects_degenerate_sizes() {
    let ws = WindowState {
        x: Some(100),
        y: Some(100),
        width: Some(0.0),
        height: Some(-5.0),
        maximized: Some(false),
        fullscreen: Some(false),
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.width, None);
    assert_eq!(clean.height, None);
    assert_eq!(clean.x, Some(100));
    assert_eq!(clean.y, Some(100));

    let bad = WindowState {
        width: Some(f64::NAN),
        height: Some(100_000_000.0),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(bad);
    assert_eq!(clean.width, None);
    assert_eq!(clean.height, None);

    let ok = WindowState {
        width: Some(1280.0),
        height: Some(800.0),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ok);
    assert_eq!(clean.width, Some(1280.0));
    assert_eq!(clean.height, Some(800.0));
}

#[test]
fn sanitize_window_state_coordinate_rules() {
    // -25600 is a legal coordinate on multi-monitor layouts (left secondary screen) and must not
    // be killed by a threshold; the restore side checks monitor intersection.
    let ws = WindowState {
        x: Some(-25600),
        y: Some(-25600),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.x, Some(-25600));
    assert_eq!(clean.y, Some(-25600));

    // The Windows minimized-parking sentinel (physical -32000, still <= -32000 after
    // low-scale conversion) and out-of-range coordinates must be rejected.
    let ws = WindowState {
        x: Some(-32000),
        y: Some(-32000),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.x, None);
    assert_eq!(clean.y, None);

    let ws = WindowState {
        x: Some(5_000_000),
        y: Some(-5_000_000),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.x, None);
    assert_eq!(clean.y, None);
}

#[test]
fn merge_window_state_keeps_last_good_geometry_when_capture_unavailable() {
    // Geometry cannot be captured while minimized / maximized / fullscreen / hidden (all None):
    // keep the last good value.
    let prev = WindowState {
        x: Some(100),
        y: Some(200),
        width: Some(1280.0),
        height: Some(800.0),
        maximized: Some(false),
        fullscreen: Some(false),
    };
    let incoming = WindowState {
        maximized: Some(true),
        ..WindowState::default()
    };
    let merged = merge_window_state(prev, incoming);
    assert_eq!(merged.x, Some(100));
    assert_eq!(merged.y, Some(200));
    assert_eq!(merged.width, Some(1280.0));
    assert_eq!(merged.height, Some(800.0));
    assert_eq!(merged.maximized, Some(true));
}

#[test]
fn merge_window_state_self_heals_poisoned_geometry() {
    let prev = WindowState {
        x: Some(-25600),
        y: Some(-25600),
        width: Some(0.0),
        height: Some(0.0),
        maximized: Some(false),
        fullscreen: Some(false),
    };
    let incoming = WindowState {
        maximized: Some(false),
        ..WindowState::default()
    };
    let merged = merge_window_state(prev, incoming);
    assert_eq!(merged.width, None);
    assert_eq!(merged.height, None);
    assert_eq!(merged.x, Some(-25600));
    assert_eq!(merged.y, Some(-25600));
}

#[test]
fn overlap_and_fallback_geometry_helpers() {
    let monitor = PhysicalRect {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1080.0,
    };
    let parked = PhysicalRect {
        x: -32000.0,
        y: -32000.0,
        width: 1280.0,
        height: 800.0,
    };
    assert_eq!(overlap_size(&parked, &monitor), (0.0, 0.0));

    let barely = PhysicalRect {
        x: monitor.width - 100.0,
        y: 0.0,
        width: 1280.0,
        height: 800.0,
    };
    let (ow, oh) = overlap_size(&barely, &monitor);
    assert_eq!((ow, oh), (100.0, 800.0));
    assert!(ow < MIN_VISIBLE_OVERLAP_W || oh < MIN_VISIBLE_OVERLAP_H);

    let inside = PhysicalRect {
        x: 10.0,
        y: 10.0,
        width: 800.0,
        height: 600.0,
    };
    assert_eq!(overlap_size(&inside, &monitor), (800.0, 600.0));

    assert_eq!(
        clamp_size_to_bounds(4000.0, 3000.0, &monitor),
        (1920.0, 1080.0)
    );
    assert_eq!(centered_position((800.0, 600.0), &monitor), (560, 240));
    assert_eq!(centered_position((3840.0, 2160.0), &monitor), (0, 0));
}

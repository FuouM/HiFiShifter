//! Window geometry: persisted state, sanitizing, merging and monitor-fit helpers.

// Minimum sane window size and coordinate limits, to validate window state read from disk.
const MIN_WINDOW_WIDTH: f64 = 200.0;
const MIN_WINDOW_HEIGHT: f64 = 160.0;
// Some platforms write sentinel values such as -32768 for unusable positions: invalid.
const INVALID_COORD_MIN: i32 = -32000;
// Extremely large coordinates are rejected too (overflow / garbage values).
const MAX_COORD_ABS: i32 = 1_000_000;

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WindowState {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub maximized: Option<bool>,
    pub fullscreen: Option<bool>,
}

pub(super) fn sanitize_window_state(mut ws: WindowState) -> WindowState {
    // Size check: finite and not below the minimum; overly large values are abnormal.
    if let Some(w) = ws.width {
        if !w.is_finite() || !(MIN_WINDOW_WIDTH..=100_000.0).contains(&w) {
            ws.width = None;
        }
    }
    if let Some(h) = ws.height {
        if !h.is_finite() || !(MIN_WINDOW_HEIGHT..=100_000.0).contains(&h) {
            ws.height = None;
        }
    }

    // Coordinate check: reject sentinels (such as -32768) and absurd values; moderate offsets
    // such as -25600 are legal on multi-monitor layouts (restore checks monitor intersection).
    if let Some(x) = ws.x {
        if x <= INVALID_COORD_MIN || x.abs() > MAX_COORD_ABS {
            ws.x = None;
        }
    }
    if let Some(y) = ws.y {
        if y <= INVALID_COORD_MIN || y.abs() > MAX_COORD_ABS {
            ws.y = None;
        }
    }

    ws
}

/// Merge on save: geometry fields that are None (minimized / maximized / fullscreen / hidden)
/// keep the last good value; flags always update. Sanitized again after merging.
pub(super) fn merge_window_state(mut prev: WindowState, incoming: WindowState) -> WindowState {
    if incoming.x.is_some() {
        prev.x = incoming.x;
    }
    if incoming.y.is_some() {
        prev.y = incoming.y;
    }
    if incoming.width.is_some() {
        prev.width = incoming.width;
    }
    if incoming.height.is_some() {
        prev.height = incoming.height;
    }
    if incoming.maximized.is_some() {
        prev.maximized = incoming.maximized;
    }
    if incoming.fullscreen.is_some() {
        prev.fullscreen = incoming.fullscreen;
    }
    sanitize_window_state(prev)
}

// ── Monitor intersection check for window restore (pure functions, called by lib.rs) ──

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Visible overlap threshold of a restored window with a monitor; below it the window counts
/// as off-screen and is centered on the primary monitor.
pub const MIN_VISIBLE_OVERLAP_W: f64 = 120.0;
pub const MIN_VISIBLE_OVERLAP_H: f64 = 60.0;

pub fn overlap_size(a: &PhysicalRect, b: &PhysicalRect) -> (f64, f64) {
    let w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    (w.max(0.0), h.max(0.0))
}

pub fn clamp_size_to_bounds(width: f64, height: f64, bounds: &PhysicalRect) -> (f64, f64) {
    (
        width.min(bounds.width).max(1.0),
        height.min(bounds.height).max(1.0),
    )
}

/// Centers the window on the monitor (top-left when not smaller than the monitor); returns
/// physical pixel coordinates (for `Position::Physical`).
pub fn centered_position(window: (f64, f64), bounds: &PhysicalRect) -> (i32, i32) {
    let x = bounds.x + ((bounds.width - window.0) / 2.0).max(0.0);
    let y = bounds.y + ((bounds.height - window.1) / 2.0).max(0.0);
    (x.round() as i32, y.round() as i32)
}

#[cfg(test)]
mod tests;

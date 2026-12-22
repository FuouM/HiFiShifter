//! Plans one range write from external clipboard anchors (pure computation, shared by the app
//! and the plugin).
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/clipboard_paste.md

use super::ParamSelectionWindow;
use std::collections::BTreeMap;

/// One anchor: time (source-domain seconds), target value, and whether the user disabled it
/// (disabled = restore the original value).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PastePoint {
    pub time_sec: f64,
    pub value: f32,
    pub disabled: bool,
}

/// The frame window one paste writes.
///
/// `values`/`present` have equal length and run contiguously from `start_frame`; a frame
/// with `present=false` means "back to baseline (original value)", not "write 0".
#[derive(Debug, Clone, PartialEq)]
pub struct PastePlan {
    pub start_frame: usize,
    pub values: Vec<f32>,
    pub present: Vec<bool>,
    /// Frames that land on anchors (disabled anchors included: they are deliberate writes too).
    pub updated: usize,
    /// Frames linearly filled between adjacent enabled anchors.
    pub filled: usize,
}

impl PastePlan {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// Maps anchors to a plan (matches the app's VocalShifter paste rule by rule):
/// 1. With a selection, the earliest clipboard time aligns to the start of the first range;
/// 2. With several ranges, only frames inside a range are written; gaps keep the original;
/// 3. Disabled points restore the original value (`present=false`);
/// 4. Adjacent enabled anchors are linearly filled, never across a gap;
/// 5. When several anchors hit one frame the later one wins (file order is time order).
pub fn plan_paste(
    points: &[PastePoint],
    frame_period_ms: f64,
    window: &ParamSelectionWindow,
    max_frames: usize,
) -> PastePlan {
    let empty = PastePlan {
        start_frame: 0,
        values: Vec::new(),
        present: Vec::new(),
        updated: 0,
        filled: 0,
    };
    if !frame_period_ms.is_finite() || frame_period_ms <= 0.0 || max_frames == 0 {
        return empty;
    }

    // Offset base: earliest readable clipboard time -> start of the first selection range.
    let min_time = points
        .iter()
        .filter(|point| point.time_sec.is_finite() && point.time_sec >= 0.0)
        .map(|point| point.time_sec)
        .fold(f64::MAX, f64::min);
    let origin = window.origin().unwrap_or(0) as isize;
    let offset_frames = if min_time < f64::MAX {
        let raw = (min_time * 1000.0) / frame_period_ms;
        if raw.is_finite() && raw >= 0.0 && raw <= isize::MAX as f64 {
            origin.saturating_sub(raw.round() as isize)
        } else {
            origin
        }
    } else {
        origin
    };

    // Keep the last anchor per frame; the BTreeMap also gives ordered iteration.
    let mut anchors: BTreeMap<usize, (bool, f32)> = BTreeMap::new();
    for point in points {
        if !point.time_sec.is_finite() || point.time_sec < 0.0 {
            continue;
        }
        let idx_f = (point.time_sec * 1000.0) / frame_period_ms;
        if !idx_f.is_finite() || idx_f < 0.0 {
            continue;
        }
        let Some(idx) = (idx_f.round() as isize)
            .checked_add(offset_frames)
            .and_then(|index| usize::try_from(index).ok())
        else {
            continue;
        };
        if idx >= max_frames || !window.allows(idx) {
            continue;
        }
        anchors.insert(idx, (point.disabled, point.value));
    }
    if anchors.is_empty() {
        return empty;
    }

    let start = *anchors.keys().next().unwrap();
    let end = *anchors.keys().next_back().unwrap();
    let mut values = vec![0.0f32; end - start + 1];
    let mut present = vec![false; end - start + 1];
    let mut updated = 0usize;
    for (index, (disabled, value)) in &anchors {
        let slot = index - start;
        values[slot] = *value;
        present[slot] = !*disabled;
        updated += 1;
    }

    let mut filled = 0usize;
    let ordered: Vec<(usize, bool, f32)> = anchors
        .iter()
        .map(|(index, (disabled, value))| (*index, *disabled, *value))
        .collect();
    for pair in ordered.windows(2) {
        let (left_index, left_disabled, left_value) = pair[0];
        let (right_index, right_disabled, right_value) = pair[1];
        if left_disabled || right_disabled || right_index <= left_index + 1 {
            continue;
        }
        if !(left_value.is_finite()
            && right_value.is_finite()
            && left_value > 0.0
            && right_value > 0.0)
        {
            continue;
        }
        let span = (right_index - left_index) as f32;
        for index in (left_index + 1)..right_index {
            if !window.allows(index) {
                continue;
            }
            let t = (index - left_index) as f32 / span;
            values[index - start] = left_value + (right_value - left_value) * t;
            present[index - start] = true;
            filled += 1;
        }
    }

    PastePlan {
        start_frame: start,
        values,
        present,
        updated,
        filled,
    }
}

#[cfg(test)]
mod tests;

//! Shared description of the parameter editor's "multi-selection to frame window".
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/selection.md

/// One target selection segment (frame units). Field names map through
/// `rename_all = "camelCase"` to the frontend's `startFrame` / `frameCount`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionFrameRange {
    pub start_frame: usize,
    pub frame_count: usize,
}

/// Multi-selection frame window: offset base + writable interval set.
#[derive(Debug, Clone, Default)]
pub struct ParamSelectionWindow {
    origin: Option<usize>,
    /// Writable intervals [start, end): ascending, disjoint, adjacent ones merged.
    ranges: Vec<(usize, usize)>,
}

impl ParamSelectionWindow {
    /// Built from multi-segment ranges; without them it uses the legacy single-window parameters
    /// (equivalent to one selection segment).
    pub fn new(
        selection_ranges: Option<Vec<SelectionFrameRange>>,
        selection_start_frame: Option<usize>,
        selection_max_frames: Option<usize>,
    ) -> Self {
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        match selection_ranges {
            Some(list) => {
                for range in list {
                    let start = range.start_frame;
                    // frame_count clamps to at least 1: same as the frontend `clamp(..., 1, MAX)`
                    let end = start.saturating_add(range.frame_count.max(1));
                    ranges.push((start, end));
                }
            }
            None => {
                if let Some(start) = selection_start_frame {
                    let end = match selection_max_frames {
                        Some(count) => start.saturating_add(count.max(1)),
                        None => usize::MAX,
                    };
                    ranges.push((start, end));
                }
            }
        }
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in ranges {
            match merged.last_mut() {
                Some(last) if start <= last.1 => {
                    if end > last.1 {
                        last.1 = end;
                    }
                }
                _ => merged.push((start, end)),
            }
        }
        let origin = merged.first().map(|(start, _)| *start);
        Self {
            origin,
            ranges: merged,
        }
    }

    /// Offset base (start of the first segment); None = does not take part in selection alignment.
    pub fn origin(&self) -> Option<usize> {
        self.origin
    }

    /// Whether selection constraints exist.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Whether the frame is writable (always true without selection constraints).
    pub fn allows(&self, idx: usize) -> bool {
        if self.ranges.is_empty() {
            return true;
        }
        self.ranges
            .iter()
            .any(|(start, end)| idx >= *start && idx < *end)
    }

    /// First frame after the end of the last segment (the write limit); None when unconstrained.
    pub fn end_bound(&self) -> Option<usize> {
        self.ranges.last().map(|(_, end)| *end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(list: &[(usize, usize)]) -> Option<Vec<SelectionFrameRange>> {
        Some(
            list.iter()
                .map(|(start_frame, frame_count)| SelectionFrameRange {
                    start_frame: *start_frame,
                    frame_count: *frame_count,
                })
                .collect(),
        )
    }

    #[test]
    fn no_constraint_allows_everything() {
        let window = ParamSelectionWindow::new(None, None, None);
        assert!(window.is_empty());
        assert_eq!(window.origin(), None);
        assert!(window.allows(0));
        assert!(window.allows(1_000_000));
    }

    #[test]
    fn legacy_single_window_behaves_like_one_range() {
        let window = ParamSelectionWindow::new(None, Some(100), Some(50));
        assert_eq!(window.origin(), Some(100));
        assert!(window.allows(100));
        assert!(window.allows(149));
        assert!(!window.allows(150));
        assert!(!window.allows(99));
        assert_eq!(window.end_bound(), Some(150));
    }

    #[test]
    fn multi_range_keeps_gap_unwritable() {
        let window = ParamSelectionWindow::new(ranges(&[(0, 100), (200, 100)]), None, None);
        assert_eq!(window.origin(), Some(0));
        assert!(window.allows(0));
        assert!(window.allows(99));
        // Gap: must not be written (paste/import never join two segments)
        assert!(!window.allows(100));
        assert!(!window.allows(199));
        assert!(window.allows(200));
        assert!(window.allows(299));
        assert!(!window.allows(300));
        assert_eq!(window.end_bound(), Some(300));
    }

    #[test]
    fn overlapping_and_touching_ranges_are_merged() {
        let window =
            ParamSelectionWindow::new(ranges(&[(200, 50), (0, 100), (100, 50)]), None, None);
        assert_eq!(window.origin(), Some(0));
        // [0,150) and [200,250) stay independent; adjacent [0,100) + [100,50) merge
        assert!(window.allows(149));
        assert!(!window.allows(150));
        assert!(window.allows(249));
        assert_eq!(window.end_bound(), Some(250));
    }

    #[test]
    fn zero_count_range_is_clamped_to_one_frame() {
        let window = ParamSelectionWindow::new(ranges(&[(10, 0)]), None, None);
        assert!(window.allows(10));
        assert!(!window.allows(11));
    }
}

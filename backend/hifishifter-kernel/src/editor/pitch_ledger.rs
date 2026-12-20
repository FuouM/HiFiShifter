//! The single representation, single assembly entry and single write entry of the original line
//! (`pitch_orig`).
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/pitch_ledger.md

use std::collections::BTreeMap;

use crate::state::{monotonic_ms, OriginalPitchState, TimelineState, TrackParamsState};

/// One root's original line: the curve and "which layout it belongs to" are an inseparable pair
/// (stored separately they drift to "new key, old curve").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PitchBaseline {
    /// Original F0 indexed by project frame (0 = no value on this frame).
    pub curve: Vec<f32>,
    /// Content key ([`crate::pitch_analysis::build_root_pitch_key`]): only answers "rerun
    /// analysis?".
    pub content_key: Option<String>,
    /// Layout key ([`crate::pitch_analysis::build_root_pitch_layout_key`]): which clip placement
    /// this curve was assembled for.
    pub layout_key: Option<String>,
    pub assembled_at_ms: u64,
}

impl PitchBaseline {
    /// Whether a **drawable** curve exists (an empty curve or no content key counts as none).
    pub fn is_absent(&self) -> bool {
        self.curve.is_empty() || self.content_key.is_none()
    }

    /// Tri-state relative to the **current layout**; a pure function reading no stored field.
    pub fn state(&self, current_layout: &str) -> OriginalPitchState {
        original_pitch_state(
            &self.curve,
            self.content_key.as_deref(),
            self.layout_key.as_deref(),
            current_layout,
        )
    }
}

/// Original-line tri-state: derived, never stored. `Stale` is drawable (the curve describes the
/// previous layout; values at old positions, 0 at new ones; the frontend lowers opacity), while
/// `Absent` means never assembled successfully and render gates must wait. `since_ms` is the time
/// this read saw the mismatch; diagnostics only, so being late affects no decision.
pub fn original_pitch_state(
    curve: &[f32],
    content_key: Option<&str>,
    layout_key: Option<&str>,
    current_layout: &str,
) -> OriginalPitchState {
    if curve.is_empty() || content_key.is_none() {
        return OriginalPitchState::Absent;
    }
    if layout_key != Some(current_layout) {
        return OriginalPitchState::Stale {
            since_ms: monotonic_ms(),
        };
    }
    OriginalPitchState::Ready
}

/// Reads the original line from a parameter table (the display-array view). One function so "which
/// three fields are read" is defined once; a dedicated fourth field was reset by composition.
pub fn baseline_of(params: &TrackParamsState) -> PitchBaseline {
    PitchBaseline {
        curve: params.pitch_orig.clone(),
        content_key: params.pitch_orig_key.clone(),
        layout_key: params.pitch_layout_key.clone(),
        assembled_at_ms: 0,
    }
}

pub fn state_of(params: &TrackParamsState, current_layout: &str) -> OriginalPitchState {
    original_pitch_state(
        &params.pitch_orig,
        params.pitch_orig_key.as_deref(),
        params.pitch_layout_key.as_deref(),
        current_layout,
    )
}

/// The single write point: curve, content key and layout key are written together. They describe
/// one fact, so a split write exposes a readable intermediate state (new key + old curve never
/// reassembles; new curve + old key reassembles forever), and neither recovers.
pub fn apply_assembled_pitch(entry: &mut TrackParamsState, baseline: &PitchBaseline) {
    entry.pitch_orig = baseline.curve.clone();
    entry.pitch_orig_key = baseline.content_key.clone();
    entry.pitch_layout_key = baseline.layout_key.clone();
    entry.pitch_assembly_partial = false;
}

/// The single invalidation point: clears only the layout key. The content key stays because a
/// layout change does not change content ([`crate::pitch_analysis::build_root_pitch_key`]
/// deliberately omits project position); clearing it would make a pure geometry change wait for
/// a whole analysis round.
pub fn invalidate_layout(entry: &mut TrackParamsState) {
    entry.pitch_layout_key = None;
}

#[derive(Clone, Debug)]
pub struct Assembly {
    /// Curve + content key + layout key (one atomic unit).
    pub baseline: PitchBaseline,
    /// Whether **all** clips hit the content cache; uncached spans are 0 and must not enter the
    /// display array.
    pub all_cache_hit: bool,
    /// Whether this root has an active pitch adjustment (render gate).
    pub has_pitch_adjustment: bool,
}

/// Assembles one root's original line from the content cache for the **current layout**. Inputs
/// are only the timeline (geometry + track settings) and the content cache; never user edits or
/// the display array. Returns `None` only when the content cache is unavailable (currently
/// always `Some`).
pub fn assemble(timeline: &TimelineState, root: &str) -> Option<Assembly> {
    let (curve, all_cache_hit, has_pitch_adjustment) =
        crate::pitch_analysis::schedule::assemble_pitch_orig_from_cache(timeline, root)?;
    Some(Assembly {
        baseline: PitchBaseline {
            curve,
            content_key: Some(crate::pitch_analysis::build_root_pitch_key(timeline, root)),
            layout_key: Some(crate::pitch_analysis::build_root_pitch_layout_key(
                timeline, root,
            )),
            assembled_at_ms: monotonic_ms(),
        },
        all_cache_hit,
        has_pitch_adjustment,
    })
}

/// Document-level single assembler: at most one [`PitchBaseline`] per root. Its owner (the
/// plugin's `DocumentSession`) has only `assemble` and `insert` (the latter for an editor session
/// publishing its own result, since a document view's `source_path` is an ARA persistent id that
/// cannot read the content cache).
#[derive(Clone, Debug, Default)]
pub struct PitchLedger {
    roots: BTreeMap<String, PitchBaseline>,
}

impl PitchLedger {
    /// Assembles for the current layout and stores; returns whether anything changed.
    pub fn assemble(&mut self, timeline: &TimelineState, root: &str) -> bool {
        let Some(assembly) = assemble(timeline, root) else {
            return false;
        };
        self.insert(root, assembly.baseline)
    }

    /// Stores an already-assembled baseline (the single write entry).
    pub fn insert(&mut self, root: &str, baseline: PitchBaseline) -> bool {
        match self.roots.get(root) {
            Some(old) if *old == baseline => false,
            _ => {
                self.roots.insert(root.to_owned(), baseline);
                true
            }
        }
    }

    pub fn get(&self, root: &str) -> Option<&PitchBaseline> {
        self.roots.get(root)
    }

    pub fn state(&self, root: &str, current_layout: &str) -> OriginalPitchState {
        self.roots
            .get(root)
            .map(|baseline| baseline.state(current_layout))
            .unwrap_or(OriginalPitchState::Absent)
    }

    pub fn retain_roots(&mut self, allowed: &std::collections::BTreeSet<String>) {
        self.roots.retain(|root, _| allowed.contains(root));
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &PitchBaseline)> {
        self.roots.iter()
    }

    pub fn len(&self) -> usize {
        self.roots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(curve: Vec<f32>, content: &str, layout: &str) -> TrackParamsState {
        TrackParamsState {
            pitch_orig: curve,
            pitch_orig_key: Some(content.to_owned()),
            pitch_layout_key: Some(layout.to_owned()),
            ..Default::default()
        }
    }

    /// Invariant: the tri-state depends only on the four inputs, never on a stored field.
    #[test]
    fn the_state_is_a_pure_function_of_the_curve_and_the_two_keys() {
        let ready = params(vec![100.0, 200.0], "content", "layout-a");
        assert_eq!(state_of(&ready, "layout-a"), OriginalPitchState::Ready);
        assert!(
            matches!(
                state_of(&ready, "layout-b"),
                OriginalPitchState::Stale { .. }
            ),
            "布局变了必须是 Stale，不是 Absent"
        );
        let absent = params(vec![], "content", "layout-a");
        assert_eq!(state_of(&absent, "layout-a"), OriginalPitchState::Absent);
        let no_key = params(vec![100.0], "", "layout-a");
        let mut no_key = no_key;
        no_key.pitch_orig_key = None;
        assert_eq!(state_of(&no_key, "layout-a"), OriginalPitchState::Absent);
    }

    /// Invariant: writes are atomic; curve, content key and layout key change together.
    #[test]
    fn applying_a_baseline_replaces_all_three_at_once() {
        let mut entry = params(vec![100.0], "content", "layout-a");
        entry.pitch_assembly_partial = true;
        let baseline = PitchBaseline {
            curve: vec![300.0],
            content_key: Some("content-2".into()),
            layout_key: Some("layout-b".into()),
            assembled_at_ms: 7,
        };
        apply_assembled_pitch(&mut entry, &baseline);
        assert_eq!(entry.pitch_orig, vec![300.0]);
        assert_eq!(entry.pitch_orig_key.as_deref(), Some("content-2"));
        assert_eq!(entry.pitch_layout_key.as_deref(), Some("layout-b"));
        assert!(!entry.pitch_assembly_partial, "组装完成必须复位等待标记");
    }

    /// Invariant: invalidation drops only the layout key; curve and content key stay.
    #[test]
    fn invalidating_the_layout_keeps_the_curve() {
        let mut entry = params(vec![100.0], "content", "layout-a");
        invalidate_layout(&mut entry);
        assert_eq!(entry.pitch_orig_key.as_deref(), Some("content"));
        assert!(
            !entry.pitch_orig.is_empty(),
            "曲线必须留着，否则线会整条消失"
        );
        assert!(matches!(
            state_of(&entry, "layout-b"),
            OriginalPitchState::Stale { .. }
        ));
    }

    #[test]
    fn the_ledger_prunes_to_the_allowed_roots() {
        let mut ledger = PitchLedger::default();
        ledger.insert(
            "a",
            PitchBaseline {
                curve: vec![1.0],
                content_key: Some("c".into()),
                layout_key: Some("l".into()),
                assembled_at_ms: 0,
            },
        );
        ledger.insert("b", PitchBaseline::default());
        ledger.retain_roots(&std::collections::BTreeSet::from(["a".to_owned()]));
        assert_eq!(ledger.len(), 1);
        assert!(ledger.get("b").is_none());
    }
}

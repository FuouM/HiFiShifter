//! Display view and baseline composed from authority runs.

use super::types::{
    canonical_param_key, default_value_for_key, is_edited_value, ParamAuthority, PlacedRun,
    DEFAULT_FRAME_PERIOD_MS, EXTRA_DYN, PITCH_EDIT, TENSION_EDIT,
};
use crate::state::{Clip, TrackParamsState};
use std::collections::BTreeMap;

/// Curves the GUI / groups can edit (no analysis-derived arrays).
pub(super) fn editable_display_curves(params: &TrackParamsState) -> Vec<(String, &[f32])> {
    let mut curves = vec![
        (PITCH_EDIT.to_owned(), params.pitch_edit.as_slice()),
        (TENSION_EDIT.to_owned(), params.tension_edit.as_slice()),
    ];
    curves.extend(
        params
            .extra_curves
            .iter()
            .map(|(key, values)| (format!("extra:{key}"), values.as_slice())),
    );
    curves
}

pub(super) fn display_curve<'a>(params: &'a TrackParamsState, key: &str) -> Option<&'a [f32]> {
    match key {
        PITCH_EDIT => Some(params.pitch_edit.as_slice()),
        TENSION_EDIT => Some(params.tension_edit.as_slice()),
        other => other
            .strip_prefix("extra:")
            .and_then(|name| params.extra_curves.get(name))
            .map(Vec::as_slice),
    }
}

/// Whether two frames count as "user changed" (float tail noise must not create a run).
pub(super) fn differs(a: f32, b: f32) -> bool {
    !a.is_finite() || !b.is_finite() || (a - b).abs() > 1e-4
}

#[derive(Clone, Debug)]
pub struct RootParamView {
    pub root: String,
    pub params: TrackParamsState,
    /// Frame-aligned with params; a parameter without an entry is all false.
    pub edited: BTreeMap<String, Vec<bool>>,
    pub authority_revision: u64,
    pub baseline_revision: u64,
    pub geometry_revision: u64,
}

impl RootParamView {
    pub fn edited_mask(&self, param: &str) -> Vec<bool> {
        let key = canonical_param_key(param);
        let count = self
            .params
            .pitch_edit
            .len()
            .max(self.params.tension_edit.len())
            .max(
                self.params
                    .extra_curves
                    .values()
                    .map(Vec::len)
                    .max()
                    .unwrap_or(0),
            );
        self.edited
            .get(&key)
            .map(|mask| {
                let mut out = mask.clone();
                out.resize(count, false);
                out
            })
            .unwrap_or_else(|| vec![false; count])
    }

    pub fn view_hash(&self) -> String {
        let bytes = serde_json::to_vec(&(
            &self.params,
            &self.edited,
            self.authority_revision,
            self.baseline_revision,
            self.geometry_revision,
        ))
        .unwrap_or_default();
        blake3::hash(&bytes).to_hex().to_string()
    }
}

/// Analysis baseline of one root track: `pitch_orig` / `dyn_orig` indexed by project frame,
/// a pure function of content cache x current layout (see the design notes).
#[derive(Clone, Debug, Default)]
pub struct RootBaseline {
    pub frame_period_ms: f64,
    /// The clip layout this array was arranged for (`build_root_pitch_layout_key`).
    pub layout_key: Option<String>,
    /// Content key (`build_root_pitch_key`): only answers "must analysis rerun".
    pub content_key: Option<String>,
    pub pitch_orig: Vec<f32>,
    pub dyn_orig: Vec<f32>,
    /// Legacy field (kernel `project.rs` states it never took part in rendering); carried with
    /// saves only.
    pub tension_orig: Vec<f32>,
    pub pitch_key: Option<String>,
    pub dyn_key: Option<String>,
    pub ready: bool,
    pub revision: u64,
    /// While analysis is unfinished the previous complete baseline is kept; this flag is a UI
    /// hint only and does not take part in composition.
    pub analysis_pending: bool,
    /// Track settings that are not part of the frame grid (static vocoder parameters:
    /// `breath_enabled` / `synth_mode` / `hifigan_tension` ...). They live in the baseline
    /// because `compose_root_view` only sees authority + baseline; any new such field must join
    /// the carry list of `display()` (see the design notes).
    pub extra_params: BTreeMap<String, f64>,
}

impl RootBaseline {
    pub fn from_params(params: &TrackParamsState) -> Self {
        Self {
            frame_period_ms: if params.frame_period_ms.is_finite() && params.frame_period_ms > 0.0 {
                params.frame_period_ms
            } else {
                DEFAULT_FRAME_PERIOD_MS
            },
            // The layout key travels with the parameter table: the assembler writes it into
            // `TrackParamsState` (see `crate::editor::pitch_ledger::apply_assembled_pitch`);
            // carry it as is. It must not be left `None` (see the design notes).
            layout_key: params.pitch_layout_key.clone(),
            content_key: params.pitch_orig_key.clone(),
            pitch_orig: params.pitch_orig.clone(),
            dyn_orig: params.dyn_orig.clone(),
            tension_orig: params.tension_orig.clone(),
            pitch_key: params.pitch_orig_key.clone(),
            dyn_key: params.dyn_orig_key.clone(),
            ready: !params.pitch_orig.is_empty()
                || params.pitch_edit.iter().any(|value| *value > 0.0)
                || !params.dyn_orig.is_empty()
                || !params.tension_orig.is_empty(),
            revision: 1,
            analysis_pending: false,
            // Track settings travel with the baseline: not curves, but the display must carry them.
            extra_params: params
                .extra_params
                .iter()
                .map(|(key, value)| (key.clone(), *value))
                .collect(),
        }
    }

    /// Stamps a layout key on this baseline: test fixtures only. In production the layout key
    /// has exactly one source, the one computed during assembly.
    #[cfg(test)]
    pub fn with_layout_for_tests(mut self, layout_key: String) -> Self {
        self.layout_key = Some(layout_key);
        self
    }

    /// Derives a baseline from a display array: test fixtures and the legacy capture path only.
    /// It fills `pitch_orig` from `pitch_edit` ("user edits frozen into originals"), so it must
    /// never run on the live path, whose baseline comes from the content cache (`baseline_for`).
    pub fn from_display(params: &TrackParamsState) -> Self {
        let mut baseline = Self::from_params(params);
        if baseline.pitch_orig.is_empty() && !params.pitch_edit.is_empty() {
            baseline.pitch_orig = params.pitch_edit.clone();
        }
        if baseline.dyn_orig.is_empty() {
            if let Some(curve) = params.extra_curves.get("dyn") {
                if curve.iter().any(|value| *value >= 0.0) {
                    baseline.dyn_orig = curve.clone();
                }
            }
        }
        baseline.ready = true;
        baseline
            .pitch_key
            .get_or_insert_with(|| "display".to_owned());
        baseline.dyn_key.get_or_insert_with(|| "display".to_owned());
        baseline.revision = 1;
        baseline
    }

    pub fn from_timeline(timeline: &crate::state::TimelineState) -> BTreeMap<String, Self> {
        timeline
            .params_by_root_track
            .iter()
            .map(|(root, params)| (root.clone(), Self::from_params(params)))
            .collect()
    }

    pub fn frame_count(&self) -> usize {
        self.pitch_orig
            .len()
            .max(self.dyn_orig.len())
            .max(self.tension_orig.len())
    }

    pub fn is_ready(&self) -> bool {
        self.ready
            && self.frame_period_ms.is_finite()
            && (0.1..=1000.0).contains(&self.frame_period_ms)
            && (self.pitch_key.is_some() || !self.pitch_orig.is_empty())
    }

    pub fn is_ready_for(&self, key: &str) -> bool {
        match key {
            PITCH_EDIT => self.is_ready(),
            EXTRA_DYN => self.ready && self.dyn_key.is_some(),
            TENSION_EDIT => self.ready,
            _ => self.ready,
        }
    }

    /// Display arrays of the baseline layer: unedited frames are the derived originals.
    /// Invariant: track settings outside the frame grid (`extra_params`, `frame_period_ms`)
    /// must be carried over, guarded by `scripts/checks/check-effect-params-survive-compose.py`.
    pub fn display(&self) -> TrackParamsState {
        let count = self.frame_count();
        let pitch_orig = self.pitch_orig.clone();
        let mut params = TrackParamsState {
            frame_period_ms: self.frame_period_ms,
            pitch_orig: pitch_orig.clone(),
            dyn_orig: self.dyn_orig.clone(),
            tension_orig: self.tension_orig.clone(),
            pitch_orig_key: self.pitch_key.clone(),
            // The layout key must be carried out as is: it is the only answer to "which layout
            // this curve belongs to" and the three-state is derived from it (see
            // `crate::editor::pitch_ledger`).
            pitch_layout_key: self.layout_key.clone(),
            dyn_orig_key: self.dyn_key.clone(),
            extra_params: self
                .extra_params
                .iter()
                .map(|(key, value)| (key.clone(), *value))
                .collect(),
            ..Default::default()
        };
        // 0 is the only "unedited" sentinel; `compose_root_view` overwrites it with runs.
        // Do not copy the whole pitch_orig in: that would disguise the baseline as user-owned.
        params.pitch_edit = vec![0.0; count];
        params.tension_edit = vec![0.0; count];
        params
            .extra_curves
            .insert("dyn".to_owned(), vec![-1.0; count]);
        params
    }
}

/// Frame-index range `[lo, hi)` a run can cover (conservative superset, one cell of slack on
/// each end; see the design notes).
pub(super) fn run_frame_window(
    run: &PlacedRun,
    frame_period_ms: f64,
    count: usize,
) -> std::ops::Range<usize> {
    if count == 0 {
        return 0..0;
    }
    let fp = frame_period_ms.max(0.1);
    let to_frame = |sec: f64| sec * 1000.0 / fp;
    let lo = to_frame(run.placement.start_sec).floor();
    // `span_end_sec` is the half-open end: the last cell still belongs to the run, so ceil + 1.
    let hi = to_frame(run.span_end_sec()).ceil() + 1.0;
    if !lo.is_finite() || !hi.is_finite() || hi <= 0.0 {
        return 0..0;
    }
    let lo = (lo.max(0.0) as usize).min(count);
    let hi = (hi.max(0.0) as usize).min(count);
    lo..hi.max(lo)
}

/// Composes the single display view from authority + baseline. Pure: reads no settings, writes
/// no state, independent of call order.
pub fn compose_root_view(
    root: &str,
    authority: &ParamAuthority,
    baseline: &RootBaseline,
    geometry_revision: u64,
) -> RootParamView {
    let mut params = baseline.display();
    let fp = if authority.frame_period_ms.is_finite() && authority.frame_period_ms > 0.0 {
        authority.frame_period_ms
    } else {
        baseline.frame_period_ms
    };
    // Authority runs can be longer than the analysis baseline (draw first, analyze later, or a
    // cold start with only saved runs), so the frame count is decided by both.
    let authority_frames = authority
        .root(root)
        .map(|root_authority| {
            root_authority
                .runs
                .values()
                .flat_map(|runs| runs.iter())
                // Size by span_end, not the last sample: a run stores cells and the last cell
                // extends to `span_end_sec`.
                .map(|run| (run.span_end_sec() * 1000.0 / fp.max(0.1)).ceil() as usize)
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    // Cap: run positions come from saves/host and can be huge; the display array must never be
    // sized by an out-of-range run (one restore could allocate gigabytes). 1M frames matches the
    // kernel's existing parameter-frame budget.
    const MAX_VIEW_FRAMES: usize = 1_000_000;
    let count = baseline
        .frame_count()
        .max(params.pitch_edit.len())
        .max(params.tension_edit.len())
        .max(authority_frames)
        .min(MAX_VIEW_FRAMES);
    if count > 0 {
        params.pitch_edit.resize(count, 0.0);
        params.tension_edit.resize(count, 0.0);
        params
            .extra_curves
            .insert("dyn".to_owned(), vec![-1.0; count]);
    }
    let mut edited: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    let Some(root_authority) = authority.roots.get(root) else {
        params.pitch_edit_user_modified = false;
        return RootParamView {
            root: root.to_owned(),
            params,
            edited,
            authority_revision: authority.revision,
            baseline_revision: baseline.revision,
            geometry_revision,
        };
    };
    for (key, runs) in &root_authority.runs {
        if count == 0 {
            break;
        }
        let mut ordered = runs.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|run| (run.seq, run.id));
        let mask = edited
            .entry(key.clone())
            .or_insert_with(|| vec![false; count]);
        for run in ordered {
            // Scan only the frames this run covers ([`run_frame_window`]); `0..count` made the
            // cost frames x runs on every parameter fetch (see the design notes).
            for frame in run_frame_window(run, fp, count) {
                let sec = frame as f64 * fp / 1000.0;
                let Some(mut value) = run.value_at_project_sec(sec) else {
                    continue;
                };
                if !is_edited_value(key, value, default_value_for_key(key)) {
                    continue;
                }
                match key.as_str() {
                    PITCH_EDIT => params.pitch_edit[frame] = value,
                    TENSION_EDIT => params.tension_edit[frame] = value,
                    EXTRA_DYN => {
                        value = value.max(0.0);
                        params
                            .extra_curves
                            .entry("dyn".to_owned())
                            .or_insert_with(|| vec![-1.0; count])[frame] = value;
                    }
                    other => {
                        let name = other.strip_prefix("extra:").unwrap_or(other).to_owned();
                        params
                            .extra_curves
                            .entry(name)
                            .or_insert_with(|| vec![default_value_for_key(other); count])[frame] =
                            value;
                    }
                }
                mask[frame] = true;
            }
        }
    }
    params.pitch_edit_user_modified = root_authority.has_edits(PITCH_EDIT);
    RootParamView {
        root: root.to_owned(),
        params,
        edited,
        authority_revision: authority.revision,
        baseline_revision: baseline.revision,
        geometry_revision,
    }
}

/// Slices the clip-local arrays out of the root view. Windowing without rebuilding curves
/// mirrors the app's root-array semantics.
pub fn compose_clip_params(
    view: &RootParamView,
    clip: &Clip,
    frame_period_ms: f64,
) -> TrackParamsState {
    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.0 {
        frame_period_ms
    } else {
        view.params.frame_period_ms
    };
    // The window must match the writer: `schedule.rs` writes clip content from `round(start)`;
    // slicing with `floor` would shift the baseline one frame early (5 ms; app path only, as
    // ARA start is always 0).
    let (start, end) = crate::frame_grid::clip_frame_window(clip.start_sec, clip.length_sec, fp);
    let slice = |values: &[f32], pad: f32| -> Vec<f32> {
        (start..end)
            .map(|index| values.get(index).copied().unwrap_or(pad))
            .collect()
    };
    // An empty array means "this layer has no baseline", not a column of zeros: padding an
    // empty dyn_orig with 0 would resolve the DYN -1 sentinel to 0 dB and mute the clip, and a
    // zero pitch_orig would pass "missing F0" off as a valid source curve. Non-empty but
    // shorter curves are still zero-padded to avoid out-of-bounds sampling.
    let slice_optional = |values: &[f32]| -> Vec<f32> {
        if values.is_empty() {
            Vec::new()
        } else {
            slice(values, 0.0)
        }
    };
    let mut out = TrackParamsState {
        frame_period_ms: fp,
        pitch_orig: slice_optional(&view.params.pitch_orig),
        pitch_edit: slice(&view.params.pitch_edit, 0.0),
        pitch_edit_user_modified: view.params.pitch_edit_user_modified,
        tension_orig: slice_optional(&view.params.tension_orig),
        tension_edit: slice(&view.params.tension_edit, 0.0),
        ..Default::default()
    };
    out.dyn_orig = slice_optional(&view.params.dyn_orig);
    for (key, curve) in &view.params.extra_curves {
        out.extra_curves.insert(
            key.clone(),
            slice(curve, default_value_for_key(&canonical_param_key(key))),
        );
    }
    out.extra_params = view.params.extra_params.clone();
    out
}

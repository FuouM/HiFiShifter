//! Pure curve helpers for the GUI and private groups. Keys are strings because `extra:{name}`
//! is an open set (an enum would need an "other" branch that drifts from real keys). They only
//! touch `TrackParamsState` arrays, independent of the removed parameter atlas.

use hifishifter_kernel::editor::param_edit::default_pad_for_key;
use hifishifter_kernel::state::TrackParamsState;

/// The "unedited" value of a curve key. Centralized because it is the single criterion for
/// "is this frame edited": the write side decides on a run with it, the display side on
/// `user_modified`.
pub(super) fn pad(key: &str) -> f32 {
    default_pad_for_key(key)
}

/// Curves the GUI/groups can edit (no analysis-derived arrays).
pub(super) fn editable_parameter_curves(params: &TrackParamsState) -> Vec<(String, &[f32])> {
    let mut curves = vec![
        ("pitch_edit".into(), params.pitch_edit.as_slice()),
        ("tension_edit".into(), params.tension_edit.as_slice()),
    ];
    curves.extend(
        params
            .extra_curves
            .iter()
            .map(|(key, values)| (format!("extra:{key}"), values.as_slice())),
    );
    curves
}

/// Writes an array back by curve key (`extra:{name}` goes to `extra_curves`).
pub(super) fn set_curve(params: &mut TrackParamsState, key: &str, values: Vec<f32>) {
    match key {
        "pitch_orig" => params.pitch_orig = values,
        "pitch_edit" => params.pitch_edit = values,
        "tension_orig" => params.tension_orig = values,
        "tension_edit" => params.tension_edit = values,
        "dyn_orig" => params.dyn_orig = values,
        _ => {
            if let Some(key) = key.strip_prefix("extra:") {
                params.extra_curves.insert(key.into(), values);
            }
        }
    }
}

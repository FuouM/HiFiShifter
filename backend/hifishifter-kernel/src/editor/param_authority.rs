//! Parameter-edit authority in project time: sparse runs of explicit user edits.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/param_authority.md

mod store;
mod types;
mod view;

pub(crate) use types::window_covers;
pub use types::{
    api_param_name, canonical_param_key, default_value_for_key, is_edited_value,
    AuthoritySanitizeReport, InvalidRun, ParamAuthority, PlacedRun, RootParamAuthority,
    RunPlacement, DEFAULT_FRAME_PERIOD_MS, EXTRA_BREATH_GAIN, EXTRA_DYN, EXTRA_VOLUME, PITCH_EDIT,
    TENSION_EDIT,
};
pub use view::{compose_clip_params, compose_root_view, RootBaseline, RootParamView};

#[cfg(test)]
mod tests;

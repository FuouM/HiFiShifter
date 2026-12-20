//! Timeline data model.
//!
//! The pure model split out of the app's `state.rs`; `AppState` (the runtime container that
//! holds Tauri and device handles) stays in the app layer.

pub mod model;

// `impl TimelineState` blocks split by domain. Types and free functions live under `model/`;
// each file holds only the methods of its domain.
mod clip_policy;
mod clips;
mod glue;
mod midi;
mod params;
mod payload;
mod source_files;
mod takes;
mod tempo;
mod tracks;

pub use clip_policy::ClipPolicy;
pub use glue::{BakedGlueSource, GlueBakePlan};
pub use midi::{
    AttachPitchSourceOutcome, AttachPitchSourceRequest, BakePitchSourceOutcome,
    BakePitchSourceRequest, BakeTarget, MidiPitchSourceRequest, MidiTakeInit, MidiTakeSnapshot,
    PitchSourceUpdate,
};
pub use model::*;
pub use tracks::{compute_track_output_gains, TrackOutputGain};

#[cfg(test)]
mod gain_layer_tests;
#[cfg(test)]
mod gain_split_tests;
#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod plugin_musical_projection_tests;
#[cfg(test)]
mod timeline_fingerprint_tests;

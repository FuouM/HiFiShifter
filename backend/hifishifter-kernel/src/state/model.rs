//! Timeline **data model**: tracks, clips, takes, parameter curves, tempo map, undo history.
//!
//! Pure data and its algorithms (no Tauri or audio-device handles); the submodules hold the
//! type definitions by topic, the sibling files of `state/` hold the `impl TimelineState`
//! methods by domain.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

mod clip;
mod clip_geometry;
mod clip_projection;
mod defaults;
mod fingerprint;
mod history;
mod kinds;
mod payloads;
mod plugin_musical;
mod scale;
mod serde_maps;
mod take;
mod timeline;
mod track_params;

pub use clip::*;
pub use clip_geometry::*;
pub(in crate::state) use defaults::*;
pub use fingerprint::*;
pub use history::*;
pub use kinds::*;
pub use payloads::*;
pub use plugin_musical::*;
pub use scale::*;
pub(crate) use serde_maps::*;
pub use take::*;
pub use timeline::*;
pub use track_params::*;

#[cfg(test)]
mod midi_take_window_tests;

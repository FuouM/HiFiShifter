//! ARA host adaptation layer: [`model`] accumulates host model callbacks into an
//! [`hifishifter_ara::mapping::AraDocument`] for the mapping layer.
//!
//! Design notes: docs/backend/hifishifter-plugin/ara/mod.md

/// Format-independent ARA instance binding (shared by VST3 and CLAP).
pub mod binder;
pub mod model;
pub mod persistence;

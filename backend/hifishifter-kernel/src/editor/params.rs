//! Parameter commands: checkpoint controls undo, and a successful write must still record
//! project dirty.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/params.md

mod binary_codec;
mod defaults;
mod mix_convert;
mod read;
mod restore;
mod write;

pub use binary_codec::{encode_param_frames_binary, encode_pfb2};
pub use defaults::resolve_extra_curve_default_value;
pub use mix_convert::convert_mix_param;
pub use read::{get_param_frames, get_static_param};
pub use restore::restore_param_frames;
pub use write::{
    set_param_frames, set_param_frames_with_present, set_static_param, stretch_track_linked_params,
};

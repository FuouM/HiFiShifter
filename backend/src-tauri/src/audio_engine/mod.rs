mod device_watch;
mod engine;
mod io;
mod output_stream;
// `pub(crate)`: the cross-check test calls `sample_automation_curve` to pin preview/export parity.
pub(crate) mod mix;
// The metronome lives in `hifishifter-kernel`; re-exported so existing paths stay valid.
pub(crate) use hifishifter_kernel::metronome;
mod resource_manager;
pub(crate) mod snapshot;
pub(crate) mod types;
pub(crate) use hifishifter_kernel::util;

pub(crate) use engine::build_clip_pitch_data_payload;
pub use engine::AudioEngine;
#[allow(unused_imports)]
pub use types::AudioEngineStateSnapshot;

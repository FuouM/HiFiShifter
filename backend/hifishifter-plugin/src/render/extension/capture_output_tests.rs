//! Regression of Capture output arbitration and "the mode is proven by material". Every field
//! symptom (no output, no timeline content, a frozen cursor) is one failure class: some stage
//! was not ready and the plug-in showed it as silence. This pins "what sounds when" as a truth
//! table so "silence" only means "there really is no material".

use super::*;
use crate::render::extension::timebase::TimebaseKind;
use hifishifter_capture::recorder::InputBlock;

/// An owner the host treats as a plain insert: never bound, mode undecided, window never opened.
///
/// This is the field shape: the host inserts the VST3 as a plain effect and the user plays
/// without opening the plug-in window.
pub(super) fn insert_owner() -> Arc<ExtensionOwner> {
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    owner
}

/// Records a stretch and promotes it to a take.
pub(super) fn record(owner: &Arc<ExtensionOwner>, frames: usize) {
    owner.capture().start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.25_f32; frames].into_boxed_slice());
    for index in 0..2_i64 {
        owner.capture().on_block(InputBlock {
            start: index * frames as i64,
            frames,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    owner.capture().stop().unwrap();
}

/// A minimal publishable snapshot (stand-in for the processed result).
pub(super) fn processed_snapshot() -> crate::render::snapshot::PlaybackSnapshot {
    crate::render::snapshot::PlaybackSnapshot {
        sample_rate: 48_000,
        origin_sample: 0,
        left: vec![0.1, 0.2],
        right: vec![0.1, 0.2],
        covered: Vec::new(),
        _reservation: None,
    }
}

mod arbiter_tests;
mod output_gate_tests;
mod pinned_start_tests;
mod position_tests;
mod realtime_logging_tests;
mod render_pass_tests;
mod restore_state_tests;
mod source_fade_tests;
mod start_gate_tests;
mod timebase_tests;

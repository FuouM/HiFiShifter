//! Audio boundary tests of `vst3.rs` (buffer layout, clearing, snapshot pass-through).

use super::*;
use hifishifter_plugin::audio_abi::{AudioBusBuffers, ProcessData};
use hifishifter_plugin_core::sync::MutexExt;

/// Gives the document another instance holding the playback role. Pass-through is judged per
/// document: with no playback instance the sole editor instance takes over rendering (see
/// `host_audio_state_tests::a_sole_editor_instance_takes_over_rendering`, the Cubase 15 shape).
/// These cases test editor and playback instances coexisting (the REAPER shape), so the playback
/// instance must exist.
pub(super) fn with_a_playback_sibling(
    model: &hifishifter_plugin::ara::model::ModelHandle,
) -> std::sync::Arc<hifishifter_plugin::render::extension::ExtensionOwner> {
    let owner =
        std::sync::Arc::new(hifishifter_plugin::render::extension::ExtensionOwner::default());
    owner
        .bind_to_document(
            model.session(),
            ara2_bridge::core::ApiGeneration::V2Final,
            ara2_bridge::plugin::ExtensionRoles::all(),
            ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .expect("playback sibling must bind");
    owner
}

mod abi_tests;
mod capture_tests;
mod snapshot_tests;
mod stream_gate_tests;

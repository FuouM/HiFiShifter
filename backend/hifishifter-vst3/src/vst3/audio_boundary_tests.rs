//! `vst3.rs` 的音频边界测试（缓冲布局、清零、快照透传）。从内联模块纯搬到这里。

use super::*;
use hifishifter_plugin::audio_abi::{AudioBusBuffers, ProcessData};
use hifishifter_plugin_core::sync::MutexExt;

/// 让文档上另有一个实例持 playback 角色。
///
/// 【为什么必须要它】"透传"的判据现在是**文档级**的：文档上没有任何 playback 实例时，
/// 唯一的编辑实例会**接管渲染**（见 `host_audio_state_tests::
/// a_sole_editor_instance_takes_over_rendering`），因为实测 Cubase 15 正是"只给一个
/// 编辑实例、于是插件永远不发声"的形态。本文件的用例要测的是"编辑实例与播放实例**并存**时的
/// 透传"（REAPER 的形态），所以必须把播放实例摆出来。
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

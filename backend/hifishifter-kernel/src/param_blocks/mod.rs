//! The single param-block model: Take source identity + Track user overlay + derived view.
//!
//! Design notes: docs/backend/hifishifter-kernel/param_blocks/mod.md

pub mod base;
pub mod compose;
pub mod editing;
pub mod layout;
pub mod projection;
pub mod types;
pub mod validate;

pub use compose::{compose_param_block_view, project_single_user_block};
pub use editing::DeletedParamBlockSnapshot;
pub use types::{
    merge_game_baseline, BaseCover, BlockGeometry, BlockLabel, GameBlockBaseline,
    ParamBlockEditSet, ParamBlockView, ProjectedBlockKind, ProjectedMember, ProjectedParamBlock,
    RootSpan, TakeKey, TakeSpan, UserParamBlock,
};
pub use validate::{validate_edit_set, validate_view};

use serde::{Deserialize, Serialize};

/// Parameter curve patch, committed in the same transaction as the block layout.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParamBlockCurvePatch {
    pub param: String,
    pub start_frame: u32,
    pub values: Vec<f32>,
}

/// Source digest: which source an analysis result belongs to (window-independent).
///
/// Details: see `source_digest` in the design notes page.
pub fn source_digest(clip: &crate::state::Clip, frame_period_ms: f64) -> String {
    let mut hasher = blake3::Hasher::new();
    // The digest composition changed (v2); the version tag must change with it.
    hasher.update(b"take_syllable_v2_content_identity");
    // Use the same content identity as the content key (`crate::state::ClipContentIdentity`).
    if let Some(identity) = clip.resolved_content_identity() {
        hasher.update(identity.token().as_bytes());
        // Generation comes from the registry: `pitch_analysis::cache::content_generation`.
        hasher.update(
            &crate::pitch_analysis::cache::content_generation(identity.token()).to_le_bytes(),
        );
    } else {
        hasher.update(clip.source_path.as_deref().unwrap_or("").as_bytes());
        hasher.update(&clip.source_file_fingerprint.unwrap_or(0).to_le_bytes());
    }
    hasher.update(&clip.source_file_size.unwrap_or(0).to_le_bytes());
    hasher.update(&clip.source_file_mtime.unwrap_or(0).to_le_bytes());
    hasher.update(&clip.duration_frames.unwrap_or(0).to_le_bytes());
    hasher.update(&clip.source_sample_rate.unwrap_or(0).to_le_bytes());
    hasher.update(&((frame_period_ms.max(0.1) * 1000.0).round() as u32).to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

pub fn validate_curve_patches(patches: &[ParamBlockCurvePatch]) -> Result<(), String> {
    let mut total = 0usize;
    for patch in patches {
        total = total.saturating_add(patch.values.len());
        if patch.param.is_empty()
            || patch.param.len() > 128
            || total > 1_000_000
            || patch.start_frame as usize + patch.values.len() > 1_000_000
            || patch.values.iter().any(|value| !value.is_finite())
        {
            return Err("Invalid: parameter block curve patch".into());
        }
    }
    Ok(())
}

pub fn apply_curve_patches(
    timeline: &crate::state::TimelineState,
    root: &str,
    patches: &[ParamBlockCurvePatch],
) -> Result<crate::state::TimelineState, String> {
    validate_curve_patches(patches)?;
    struct Candidate(std::sync::Mutex<crate::state::TimelineState>);
    impl crate::editor::ParamHost for Candidate {
        fn timeline(&self) -> &std::sync::Mutex<crate::state::TimelineState> {
            &self.0
        }
        fn checkpoint_timeline(&self, _: &crate::state::TimelineState, _: crate::state::HistoryOp) {
        }
        fn mark_dirty(&self) {}
        fn publish_timeline(&self, _: crate::state::TimelineState) {}
    }
    let candidate = Candidate(std::sync::Mutex::new(timeline.clone()));
    for patch in patches {
        let result = crate::editor::params::set_param_frames_with_present(
            &candidate,
            root.to_owned(),
            patch.param.clone(),
            patch.start_frame,
            patch.values.clone(),
            Some(vec![true; patch.values.len()]),
            Some(false),
        );
        if result["ok"] != true {
            return Err(result["error"]
                .as_str()
                .unwrap_or("block curve edit failed")
                .into());
        }
    }
    Ok(candidate.0.into_inner().unwrap())
}

/// Whether two timelines differ only in param-block edits/views (no audio re-render needed).
pub fn timeline_equal_except_blocks(
    left: &crate::state::TimelineState,
    right: &crate::state::TimelineState,
) -> bool {
    let strip = |mut snapshot: crate::state::TimelineState| {
        for params in snapshot.params_by_root_track.values_mut() {
            params.param_block_edits = ParamBlockEditSet::empty();
            params.param_block_view = None;
        }
        snapshot
            .params_by_root_track
            .retain(|_, params| !params.is_empty_project_data());
        serde_json::to_value(snapshot).ok()
    };
    strip(left.clone()) == strip(right.clone())
}

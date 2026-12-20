//! Glue support: the bake plan and baked-source descriptor around `TimelineState::glue_clips`.
//!
//! The render itself lives outside `state` (`crate::editor::glue`).

use super::model::*;
use crate::audio_utils::WavInfo;
use std::collections::HashSet;
use std::path::PathBuf;

/// What a glue bake renders: the selected audio clips of one track over their merged span
/// (from [`TimelineState::glue_bake_plan`]).
#[derive(Debug, Clone)]
pub struct GlueBakePlan {
    pub track_id: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub clip_ids: HashSet<String>,
}

/// The rendered audio of a glue bake: a temp WAV and its info (`None` when it could not be
/// read). Applied by [`TimelineState::glue_clips`].
#[derive(Debug)]
pub struct BakedGlueSource {
    pub path: PathBuf,
    pub info: Option<WavInfo>,
}

impl TimelineState {
    /// The selection glue works on: at least two clips on one track, sorted by start.
    pub(super) fn glue_selection(&self, clip_ids: &[String]) -> Option<Vec<Clip>> {
        if clip_ids.len() < 2 {
            return None;
        }
        let mut selected: Vec<Clip> = self
            .clips
            .iter()
            .filter(|c| clip_ids.contains(&c.id))
            .cloned()
            .collect();
        if selected.len() < 2 {
            return None;
        }
        let track_id = selected[0].track_id.clone();
        if selected.iter().any(|c| c.track_id != track_id) {
            return None;
        }
        selected.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
        Some(selected)
    }

    /// What the glue of `clip_ids` must bake, or `None` when nothing needs baking (invalid
    /// selection, or pitch-reference blocks, which glue without audio). The caller bakes it
    /// outside `state` (`crate::editor::glue::bake_glue`) and passes the result to
    /// [`Self::glue_clips`].
    pub fn glue_bake_plan(&self, clip_ids: &[String]) -> Option<GlueBakePlan> {
        let selected = self.glue_selection(clip_ids)?;
        if selected.iter().all(|c| c.has_pitch_source()) {
            return None;
        }
        let first = selected.first()?;
        let start_sec = first.start_sec;
        let end_sec = selected
            .iter()
            .map(|c| c.start_sec + c.length_sec)
            .fold(start_sec, f64::max);
        Some(GlueBakePlan {
            track_id: first.track_id.clone(),
            start_sec,
            end_sec,
            clip_ids: selected.iter().map(|c| c.id.clone()).collect(),
        })
    }
}

//! Glue bake: renders the selected clips into one temp WAV; `state` only applies the result.

use crate::state::{BakedGlueSource, GlueBakePlan, TimelineState};
use uuid::Uuid;

/// Renders the plan's clips into a temp WAV. `None` when the temp dir is unavailable or the
/// render fails (the half-written file is deleted); the glue then keeps the first clip's source.
///
/// Runs a whole offline mix: the caller decides under which locks.
pub fn bake_glue(timeline: &TimelineState, plan: &GlueBakePlan) -> Option<BakedGlueSource> {
    let glue_path = crate::temp_manager::hifishifter_temp_dir()
        .map(|dir| dir.join(format!("glue_{}.wav", Uuid::new_v4().simple())))
        .ok()?;

    let mut render_timeline = timeline.clone();
    render_timeline.ensure_project_end_sec(plan.end_sec);
    render_timeline
        .clips
        .retain(|c| plan.clip_ids.contains(&c.id));

    for tr in &mut render_timeline.tracks {
        if tr.id == plan.track_id {
            tr.muted = false;
            tr.solo = false;
            tr.volume = 1.0;
        } else {
            tr.muted = true;
            tr.solo = false;
            tr.volume = 0.0;
        }
    }

    let render_result = crate::mixdown::render_mixdown_to_file(
        &render_timeline,
        &glue_path,
        crate::mixdown::MixdownOptions {
            sample_rate: 44_100,
            start_sec: plan.start_sec,
            end_sec: Some(plan.end_sec),
            stretch: crate::time_stretch::resolved_external_stretch_algorithm(),
            apply_pitch_edit: true,
            // Glue baking is fixed to 32-bit float WAV (internal temp file).
            output: crate::encode::OutputSpec::wav_32f(),
            cancel_flag: None,
            progress: None,
            cache_stats: None,
            gain_scope: crate::gain::GainScope::AppOwned,
        },
    );

    if render_result.is_err() {
        // Render failed: nothing references the half-written glue file; delete it.
        let _ = std::fs::remove_file(&glue_path);
        return None;
    }
    let info = crate::audio_utils::try_read_wav_info(&glue_path, 4096);
    Some(BakedGlueSource {
        path: glue_path,
        info,
    })
}

/// Glues `clip_ids`: bakes the audio when the selection needs it, then applies the result.
pub fn glue_clips(timeline: &mut TimelineState, clip_ids: &[String]) {
    let baked = timeline
        .glue_bake_plan(clip_ids)
        .and_then(|plan| bake_glue(timeline, &plan));
    timeline.glue_clips(clip_ids, baked);
}

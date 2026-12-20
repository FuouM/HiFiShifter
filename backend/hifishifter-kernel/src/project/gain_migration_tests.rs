use super::*;
use crate::state::TimelineState;
use std::path::Path;

fn legacy_timeline() -> TimelineState {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("legacy".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let clip = tl.clips.iter_mut().find(|clip| clip.id == clip_id).unwrap();
    clip.gain = 0.5;
    clip.clip_gain = 1.0;
    clip.sync_take_from_flat();
    tl
}

#[test]
fn a_v7_project_moves_its_single_gain_to_the_item_layer_once() {
    let (tl, _) = finalize_timeline_for_session(legacy_timeline(), Path::new("."), 7);
    let clip = &tl.clips[0];
    assert!((clip.clip_gain - 0.5).abs() < 1e-6);
    assert!((clip.takes[0].gain - 1.0).abs() < 1e-6);
    assert!((clip.gain - 1.0).abs() < 1e-6);
}

#[test]
fn a_v8_project_keeps_take_gain_on_the_take_layer() {
    let (tl, _) = finalize_timeline_for_session(legacy_timeline(), Path::new("."), 8);
    let clip = &tl.clips[0];
    assert!((clip.clip_gain - 1.0).abs() < 1e-6);
    assert!((clip.takes[0].gain - 0.5).abs() < 1e-6);
    assert!((clip.gain - 0.5).abs() < 1e-6);
}

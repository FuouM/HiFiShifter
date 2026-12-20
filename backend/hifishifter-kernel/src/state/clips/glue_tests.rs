//! Characterization of `glue_clips`: the fields of the produced clip with a successful bake and
//! with a failed one (`None`), plus the bake plan the caller renders from.

use crate::audio_utils::WavInfo;
use crate::state::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

const BAKED_PATH: &str = "mock/glue_baked.wav";

/// Two audio clips on one track (A at 0..2 s, B at 3..4 s) with non-default fields on A (the
/// first clip, which the glued clip inherits from), plus an unrelated clip C that must survive.
fn timeline_with_two_audio_clips() -> (TimelineState, String, String, String) {
    let mut tl = TimelineState::default();
    let track = tl.tracks[0].id.clone();
    let a = tl.add_clip(
        Some(track.clone()),
        Some("A".into()),
        Some(0.0),
        Some(2.0),
        Some("mock/a.wav".into()),
        Default::default(),
    );
    let b = tl.add_clip(
        Some(track.clone()),
        Some("B".into()),
        Some(3.0),
        Some(1.0),
        Some("mock/b.wav".into()),
        Default::default(),
    );
    let c = tl.add_clip(
        Some(track),
        Some("C".into()),
        Some(8.0),
        Some(1.0),
        Some("mock/c.wav".into()),
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == a).unwrap();
        clip.gain = 0.5;
        clip.clip_gain = 0.8;
        clip.muted = true;
        clip.playback_rate = 2.0;
        clip.reversed = true;
        clip.loop_enabled = true;
        clip.source_start_sec = 1.0;
        clip.source_end_sec = 5.0;
        clip.fade_in_sec = 0.2;
        clip.fade_out_sec = 0.3;
        clip.fade_in_shape = 0.7;
        clip.group_id = Some("group-a".into());
        clip.extra_curves = Some(HashMap::from([("k".to_string(), vec![0.5f32])]));
        clip.extra_params = Some(HashMap::from([("p".to_string(), 1.0f64)]));
        clip.sync_take_from_flat();
    }
    (tl, a, b, c)
}

fn baked_source() -> BakedGlueSource {
    BakedGlueSource {
        path: PathBuf::from(BAKED_PATH),
        info: Some(WavInfo {
            sample_rate: 44_100,
            total_frames: 176_400,
            duration_sec: 4.0,
            channels: 2,
            waveform_preview: vec![0.1, 0.2],
        }),
    }
}

fn glued_clip<'a>(tl: &'a TimelineState, ids: &[&String]) -> &'a Clip {
    assert!(
        tl.clips.iter().all(|c| !ids.contains(&&c.id)),
        "sources are removed"
    );
    let id = tl
        .selected_clip_id
        .as_ref()
        .expect("the glued clip is selected");
    tl.clips
        .iter()
        .find(|c| &c.id == id)
        .expect("selected id exists")
}

#[test]
fn a_successful_bake_replaces_the_clips_with_one_baked_single_take_clip() {
    let (mut tl, a, b, c) = timeline_with_two_audio_clips();
    tl.glue_clips(&[a.clone(), b.clone()], Some(baked_source()));

    assert_eq!(tl.clips.len(), 2);
    assert_eq!(tl.clips[0].id, c, "unrelated clips keep their place");
    assert_eq!(
        tl.clips[1].id,
        *tl.selected_clip_id.as_ref().unwrap(),
        "glued clip goes last"
    );
    let g = glued_clip(&tl, &[&a, &b]);

    assert!(g.id.starts_with("clip"));
    assert_eq!(g.name, "Glued");
    assert_eq!(g.group_id, None);
    assert_eq!(g.start_sec, 0.0);
    assert_eq!(g.length_sec, 4.0, "merged span 0..4");
    assert!(tl.project_sec >= 4.0);

    assert_eq!(g.source_path.as_deref(), Some(BAKED_PATH));
    assert_eq!(g.duration_sec, Some(4.0));
    assert_eq!(g.duration_frames, Some(176_400));
    assert_eq!(g.source_sample_rate, Some(44_100));
    assert_eq!(g.waveform_preview, Some(vec![0.1, 0.2]));
    assert_eq!((g.source_start_sec, g.source_end_sec), (0.0, 4.0));
    assert_eq!(g.playback_rate, 1.0);
    assert!(!g.reversed);
    assert!(!g.loop_enabled);
    assert_eq!((g.gain, g.clip_gain), (1.0, 1.0));
    assert!(!g.muted);
    assert_eq!((g.fade_in_sec, g.fade_out_sec), (0.0, 0.0));
    assert_eq!((g.fade_in_shape, g.fade_out_shape), (0.0, 0.0));
    assert_eq!((g.fade_in_dir, g.fade_out_dir), (0.0, 0.0));
    assert!(g.extra_curves.is_none() && g.extra_params.is_none());
    let range = g.pitch_range.as_ref().unwrap();
    assert_eq!((range.min, range.max), (-24.0, 24.0));

    assert_eq!(g.takes.len(), 1, "a baked clip has exactly one take");
    assert_eq!(g.active_take_id.as_deref(), Some(g.takes[0].id.as_str()));
    assert_eq!(g.takes[0].source_path.as_deref(), Some(BAKED_PATH));
}

#[test]
fn a_failed_bake_keeps_the_first_clips_content_over_the_merged_span() {
    let (mut tl, a, b, c) = timeline_with_two_audio_clips();
    tl.glue_clips(&[b.clone(), a.clone()], None);

    assert_eq!(tl.clips.len(), 2);
    assert_eq!(tl.clips[0].id, c);
    let g = glued_clip(&tl, &[&a, &b]);

    assert_eq!(g.name, "Glued");
    assert_eq!(g.group_id, None);
    assert_eq!((g.start_sec, g.length_sec), (0.0, 4.0));
    assert!(tl.project_sec >= 4.0);

    // The first clip by start time (A, even though the ids were passed B first) is inherited.
    assert_eq!(g.source_path.as_deref(), Some("mock/a.wav"));
    assert_eq!((g.source_start_sec, g.source_end_sec), (1.0, 5.0));
    assert_eq!(g.playback_rate, 2.0);
    assert!(g.reversed);
    assert_eq!((g.gain, g.clip_gain), (0.5, 0.8));
    assert!(g.muted);
    assert_eq!((g.fade_in_sec, g.fade_out_sec), (0.2, 0.3));
    assert!(g.extra_curves.is_some() && g.extra_params.is_some());
    assert!(
        !g.loop_enabled,
        "the merged span must not repeat the first clip's window"
    );

    assert_eq!(g.takes.len(), 1);
    assert_eq!(g.active_take_id.as_deref(), Some(g.takes[0].id.as_str()));
    assert_eq!(g.takes[0].source_path.as_deref(), Some("mock/a.wav"));
}

#[test]
fn glue_needs_two_clips_on_one_track() {
    let (mut tl, a, b, _c) = timeline_with_two_audio_clips();
    let before = tl.clips.len();
    tl.glue_clips(std::slice::from_ref(&a), Some(baked_source()));
    assert_eq!(tl.clips.len(), before);
    assert_eq!(
        tl.glue_bake_plan(std::slice::from_ref(&a))
            .map(|p| p.start_sec),
        None
    );

    let other = tl.add_track(Some("Other".into()), None, None);
    let d = tl.add_clip(
        Some(other),
        Some("D".into()),
        Some(0.0),
        Some(1.0),
        Some("mock/d.wav".into()),
        Default::default(),
    );
    let before = tl.clips.len();
    tl.glue_clips(&[a.clone(), d.clone()], Some(baked_source()));
    assert_eq!(
        tl.clips.len(),
        before,
        "clips on different tracks do not glue"
    );
    assert!(tl.glue_bake_plan(&[a, d]).is_none());
    assert!(tl.glue_bake_plan(&[b]).is_none());
}

#[test]
fn the_bake_plan_covers_the_selected_clips_over_their_merged_span() {
    let (tl, a, b, c) = timeline_with_two_audio_clips();
    let plan = tl.glue_bake_plan(&[b.clone(), a.clone()]).unwrap();
    assert_eq!(plan.track_id, tl.tracks[0].id);
    assert_eq!((plan.start_sec, plan.end_sec), (0.0, 4.0));
    assert_eq!(plan.clip_ids, HashSet::from([a, b]));
    assert!(!plan.clip_ids.contains(&c));
}

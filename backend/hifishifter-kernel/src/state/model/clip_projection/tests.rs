use crate::models::PitchRange;
use crate::state::{ClipPolicy, TimelineState};

/// Every skip-serialized projection field written through its setter (then synced to the take,
/// as callers do) survives a save/load round trip: the take is the authority on disk and
/// `normalize_clip_takes` projects it back.
#[test]
fn projection_fields_written_through_setters_survive_a_round_trip() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("clip".into()),
        Some(1.0),
        Some(2.0),
        Some("/mock/a.wav".into()),
        ClipPolicy::default(),
    );
    {
        let clip = timeline.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.set_source_path(Some("/mock/b.wav".into()));
        clip.set_source_path_relative(Some("b.wav".into()));
        clip.set_duration_sec(Some(4.5));
        clip.set_duration_frames(Some(198_450));
        clip.set_source_sample_rate(Some(44_100));
        clip.set_source_file_fingerprint(Some(0xfeed));
        clip.set_pitch_range(Some(PitchRange {
            min: -12.0,
            max: 7.0,
        }));
        clip.set_gain(0.5);
        clip.set_source_start_sec(0.25);
        clip.set_source_end_sec(2.25);
        clip.set_playback_rate(1.5);
        clip.set_reversed(true);
        clip.set_channel_mode(2);
        clip.set_source_channels(Some(2));
        clip.set_loop_enabled(true);
        clip.sync_take_from_flat();
    }

    let json = serde_json::to_value(&timeline).unwrap();
    let mut loaded: TimelineState = serde_json::from_value(json).unwrap();
    loaded.normalize_clip_takes();
    let clip = loaded.clips.iter().find(|c| c.id == clip_id).unwrap();

    assert_eq!(clip.source_path().as_deref(), Some("/mock/b.wav"));
    assert_eq!(clip.source_path_relative().as_deref(), Some("b.wav"));
    assert_eq!(clip.duration_sec(), Some(4.5));
    assert_eq!(clip.duration_frames(), Some(198_450));
    assert_eq!(clip.source_sample_rate(), Some(44_100));
    assert_eq!(clip.source_file_fingerprint(), Some(0xfeed));
    let range = clip.pitch_range().as_ref().unwrap();
    assert_eq!((range.min, range.max), (-12.0, 7.0));
    assert_eq!(clip.gain(), 0.5);
    assert_eq!(clip.source_start_sec(), 0.25);
    assert_eq!(clip.source_end_sec(), 2.25);
    assert_eq!(clip.playback_rate(), 1.5);
    assert!(clip.reversed());
    assert_eq!(clip.channel_mode(), 2);
    assert_eq!(clip.source_channels(), Some(2));
    assert!(clip.loop_enabled());
}

/// A setter without the sync is lost on the next normalize: the take stays the authority.
/// This pins why writers must call `sync_take_from_flat()` (and why K6 lists them).
#[test]
fn a_projection_write_without_sync_is_replaced_by_the_take() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        None,
        Some(0.0),
        Some(1.0),
        Some("/mock/a.wav".into()),
        ClipPolicy::default(),
    );
    let clip = timeline.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
    clip.set_source_start_sec(0.5);
    clip.normalize_takes();
    assert_eq!(clip.source_start_sec(), 0.0);
}

use super::*;
use crate::host::geometry::HostClipGeometry;

fn geometry(rate: f64, start: f64, length: f64) -> HostClipGeometry {
    HostClipGeometry {
        item_id: "item-1".into(),
        take_id: "take-1".into(),
        start_sec: start,
        source_start_sec: 0.0,
        duration_sec: length,
        snap_offset_sec: 0.0,
        playback_rate: rate,
        play_rate_signed: rate,
        reversed: false,
        section: None,
        preserve_pitch: false,
        channel_mode: 0,
        take_pitch: 0.0,
        item_timebase: 0,
        auto_stretch: false,
        muted: false,
        item_gain: 1.0,
        group_id: 0,
        take_gain: 1.0,
        markers: Vec::new(),
        fade_in_sec: 0.0,
        fade_out_sec: 0.0,
        fade_in_shape: 0.0,
        fade_out_shape: 0.0,
        fade_in_dir: 0.0,
        fade_out_dir: 0.0,
        fade_in_dir_new: 0.0,
        fade_out_dir_new: 0.0,
        fade_in_dir2_new: 0.0,
        fade_out_dir2_new: 0.0,
        fade_axes_v2: None,
        auto_fade_in_sec: 0.0,
        auto_fade_out_sec: 0.0,
        auto_fade_in_sec_host: 0.0,
        auto_fade_out_sec_host: 0.0,
        loop_source: false,
        source_file_name: None,
        source_length_sec: None,
    }
}

fn host_facts(rate: f64, start: f64, length: f64) -> HostFacts {
    let g = geometry(rate, start, length);
    let mut facts = HostFacts::empty();
    facts.items.insert(
        "item-1".into(),
        ItemFacts {
            start_sec: g.start_sec,
            length_sec: g.duration_sec,
            playback_rate: g.playback_rate,
            reversed: g.reversed,
            loop_source: g.loop_source,
            channel_mode: g.channel_mode,
            muted: g.muted,
            item_gain: g.item_gain,
            group_id: g.group_id,
            snap_offset_sec: g.snap_offset_sec,
            takes: vec![("take-1".to_string(), g.playback_rate)],
        },
    );
    facts
}

fn clip() -> Clip {
    serde_json::from_value(serde_json::json!({
        "id":"ara-item-item-1","track_id":"t","name":"c",
        "start_sec":0.0,"length_sec":1.0,
        "takes":[{"id":"take-1","source_start_sec":0.0,"source_end_sec":1.0}]
    }))
    .expect("clip parses")
}

/// **Invariant: the host rate must reach the clip.** Field root cause of "stretching an item
/// leaves the line unchanged and the sound wrong": the rate stayed 1.0, so the layout key was
/// unchanged and the F0 mapping stale.
#[test]
fn the_host_playback_rate_reaches_the_clip() {
    let mut clip = clip();
    let report = host_facts(2.0, 0.0, 0.5).project(&mut clip, "item-1", ProjectScope::Render);
    assert!(report.applied && report.changed);
    assert!(
        (clip.playback_rate() - 2.0).abs() < 1e-6,
        "got {}",
        clip.playback_rate()
    );
    assert!((clip.takes[0].playback_rate - 2.0).abs() < 1e-6);
    assert!((clip.length_sec - 0.5).abs() < 1e-9);
}

/// **Invariant: projecting the same host facts again must not report "changed".** Float jitter
/// counted as change would invalidate the render cache forever (4-30 Hz re-render when idle).
#[test]
fn projecting_the_same_facts_twice_converges() {
    let mut clip = clip();
    let facts = host_facts(0.6646, 3.25, 1.627033);
    assert!(
        facts
            .project(&mut clip, "item-1", ProjectScope::Render)
            .changed
    );
    let second = facts.project(&mut clip, "item-1", ProjectScope::Render);
    assert!(!second.changed, "second projection must be a no-op");
}

/// **Invariant: the item-layer and take-layer rates must not be multiplied twice.**
#[test]
fn the_clip_level_rate_is_not_multiplied_twice() {
    let mut clip = clip();
    clip.clip_playback_rate = 2.0;
    clip.normalize_takes();
    host_facts(2.0, 0.0, 1.0).project(&mut clip, "item-1", ProjectScope::Render);
    assert!(
        (clip.playback_rate() - 2.0).abs() < 1e-6,
        "got {}",
        clip.playback_rate()
    );
}

/// **Invariant: no field is written when there is no host item.**
#[test]
fn a_clip_without_a_host_item_is_untouched() {
    let mut clip = clip();
    let before = serde_json::to_value(&clip).unwrap();
    let report = host_facts(2.0, 9.0, 9.0).project(&mut clip, "item-2", ProjectScope::Editor);
    assert!(!report.applied && !report.changed);
    assert_eq!(before, serde_json::to_value(&clip).unwrap());
}
